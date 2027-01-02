import { paymentFrame, resolutionCases } from "./resolutionPaymentFixture";
import type { CardPrinting, DeckPrinting } from "../types";
/**
 * Integration-style tests for `P2PHostAdapter` covering the 3-4p multiplayer
 * additions (per-guest fan-out, token issuance, action verification, kick,
 * reconnect, grace-window timers). Uses `vi.useFakeTimers()` so timer
 * assertions are deterministic.
 *
 * The WASM engine is mocked entirely — these tests verify adapter wiring,
 * not engine behavior (engine concede tests live in `crates/engine`).
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import i18n from "i18next";
import deMultiplayer from "../../i18n/locales/de/multiplayer.json";
import React from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import type Peer from "peerjs";
import type { DataConnection } from "peerjs";

import digChoiceFixture from "../../../../fixtures/adapter-contract/waiting_for_dig_choice.json";
import { ContestOverlay } from "../../components/contest/ContestOverlay";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useContestStore } from "../../stores/contestStore";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { buildGameState, buildPassOffer, buildStackEntry, gameStateFactory } from "../../test/factories/gameStateFactory";
import { trackSeatActivations } from "../../components/board/seatActivation";
import { abandonPendingDispatches, dispatchAction, dispatchActionWithOutcome, processRemoteUpdate } from "../../game/dispatch";
import { retainTouchTracking, UN_TOUCH_ATTRIBUTE, UN_TOUCH_INCARNATION_ATTRIBUTE } from "../../game/unTouch";
import { P2PGuestAdapter, P2PHostAdapter, playerSlotsFromSeatView, type P2PAdapterEvent } from "../p2p-adapter";
import { AdapterError, AdapterErrorCode, supportsAiDecisionDiagnostics, supportsMatchConcede, supportsTakeback, supportsTurnRewind, type EngineSnapshot, type FormatConfig, type GameAction, type GameEvent, type GameLogEntry, type GameState, type MatchConfig, type PersistedGameState, type WaitingFor, type RestoredGameStateResult, type TakebackReply, type TakebackVote } from "../types";
import { PROTOCOL_VERSION, WebSocketAdapter, type WsAdapterEvent } from "../ws-adapter";
import type { InteractionChoiceId, InteractionId, InteractionSubmission } from "../generated/interaction";
import { isTeammateSeat } from "../../viewmodel/gameStateView";
import type { SeatKind, SeatState } from "../../multiplayer/seatTypes";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import { PEER_CONNECT_OPTIONS, peerIdForRoom, RECONNECT_DIAL_TIMEOUT_MS } from "../../network/connection";
import { draftRoomHostProof, type DraftRoomBinding } from "../../network/draftProtocol";
import { WIRE_PROTOCOL_VERSION, encodeWireMessage, type P2PMessage } from "../../network/protocol";
import type * as Protocol from "../../network/protocol";
import { buildGameObject } from "../../test/factories/gameObjectFactory";
import { p2pFinalStateCommitment, type P2PTerminalResult } from "../../services/p2pTerminalResult";
import type { FullTerminalDelivery } from "../../services/fullTerminalResult";
import { claimP2PHostLease, ownsP2PHostLease } from "../../services/p2pSession";
import type { PersistedP2PHostSession } from "../../services/gamePersistence";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { submitDeckList, type SubmissionDeck } from "../../services/deckSubmission";
import type { PrintingEntry } from "../../services/scryfall";
import type * as Scryfall from "../../services/scryfall";
import { printingsFixtureResponse } from "../../services/__tests__/printingsFixture";
import { kickerActions } from "./kickerFixture";
import { capturedDeclaration, declarationCases, declarationProjection, actionFrames, protocolDeclaration } from "./buybackFixture";
import { expectPaymentView, paymentDerived } from "./entryPaymentFixture";
import { announcedSince, arrivedNow } from "../../animation/announcedEvents";
import { expectPonderView, ponderDerived } from "./ponderChoiceFixture";
import { expectDerivedResult, resultDerivedSequences } from "./resultRecordFixtures";

const ownerArt = vi.hoisted(() => ({ face: vi.fn(), printings: vi.fn() }));
vi.mock("../../services/scryfall", async (original) => ({
  ...await original<typeof Scryfall>(), getCardPrintings: ownerArt.printings,
}));

/** `multiplayer:reconnectRejected.hostDisconnectedBeforeSetup`, rendered in English. */
const HOST_DISCONNECTED_BEFORE_SETUP = "Host disconnected before game setup completed";

// `vi.mock` is hoisted above imports, so the factory can't reference module
// scope. Inline the wire-format stub. See `./protocolTestStub.ts` for the
// rationale: `CompressionStream` doesn't drain under fake timers in happy-dom,
// so adapter tests bypass the gzip path. The dedicated `protocol.test.ts`
// exercises the real wire format under real timers.
vi.mock("../../network/protocol", async (orig) => {
  const real = await orig<typeof import("../../network/protocol")>();
  const SENTINEL = 0xff;
  return {
    ...real,
    encodeWireMessage: vi.fn(async (msg: unknown) => {
      const bytes = new TextEncoder().encode(JSON.stringify(msg));
      const out = new Uint8Array(1 + bytes.length);
      out[0] = SENTINEL;
      out.set(bytes, 1);
      return out;
    }),
    decodeWireMessage: async (bytes: Uint8Array) => {
      if (bytes[0] !== SENTINEL) return real.decodeWireMessage(bytes);
      return real.validateMessage(JSON.parse(new TextDecoder().decode(bytes.subarray(1))));
    },
  };
});

const terminalMocks = vi.hoisted(() => ({
  clearP2PTerminalResult: vi.fn(async () => undefined),
  commitP2PTerminalResult: vi.fn(async () => true),
}));

vi.mock("../../services/p2pTerminalResult", async (orig) => {
  const actual = await orig<typeof import("../../services/p2pTerminalResult")>();
  return {
    ...actual,
    clearP2PTerminalResult: terminalMocks.clearP2PTerminalResult,
    commitP2PTerminalResult: terminalMocks.commitP2PTerminalResult,
  };
});

const persistenceMocks = vi.hoisted(() => ({
  clearGame: vi.fn(async () => undefined),
  clearGameStrict: vi.fn(async () => undefined),
  clearFullTerminalCleanupStrict: vi.fn(async () => undefined),
  clearP2PHostSession: vi.fn(async () => undefined),
  saveFullTerminalCleanupStrict: vi.fn(async () => undefined),
  saveGame: vi.fn(async () => undefined),
  saveP2PHostSession: vi.fn(async () => undefined),
  saveResumableGameStrict: vi.fn<() => Promise<void>>(async () => undefined),
}));

vi.mock("../../services/gamePersistence", async (orig) => {
  const actual = await orig<typeof import("../../services/gamePersistence")>();
  return {
    ...actual,
    clearGame: persistenceMocks.clearGame,
    clearGameStrict: persistenceMocks.clearGameStrict,
    clearFullTerminalCleanupStrict: persistenceMocks.clearFullTerminalCleanupStrict,
    clearP2PHostSession: persistenceMocks.clearP2PHostSession,
    saveFullTerminalCleanupStrict: persistenceMocks.saveFullTerminalCleanupStrict,
    saveGame: persistenceMocks.saveGame,
    saveP2PHostSession: persistenceMocks.saveP2PHostSession,
    saveResumableGameStrict: persistenceMocks.saveResumableGameStrict,
  };
});

// ── Mock the WasmAdapter so we don't need an actual WASM build ─────────────
// `vi.hoisted` lets us share these refs with the hoisted vi.mock factory.
const mocks = vi.hoisted(() => {
  const getState = vi.fn(async () => ({
    players: [],
    objects: {},
    waiting_for: { type: "Priority", data: { player: 0 } },
  }));
  const getLegalActions = vi.fn(async () => ({
    actions: [],
    autoPassRecommended: false,
  }));
  const checkDeckCompatibility = vi.fn(async () => ({
    selected_format_compatible: true,
    selected_format_reasons: [] as string[],
  }));
  // The ENFORCING gate the host's per-guest deck check uses. Deliberately a
  // separate mock from `checkDeckCompatibility` above: the two return different
  // shapes AND different verdicts for a Custom format (definite `false` here,
  // "no opinion" there), so a test that mocks the wrong one would prove
  // nothing about the kick path.
  const evaluateDeckFormatGate = vi.fn(async () => ({
    compatible: true,
    reasons: [] as string[],
  }));
  // The engine's resource bound on a guest deck's printings sidecar: resolves
  // when in bounds, rejects with the engine's reason on abuse. The host's
  // admission check is fail-closed, so a mock that did not resolve would kick
  // every guest in this suite.
  const admitDeckPrintings = vi.fn(async (printings: unknown) => printings ?? []);
  const decodeDeckSleeve = vi.fn(async (sleeve: unknown) => sleeve);
  const getViewerSnapshot = vi.fn(async (pid: number) => ({
    state: { filteredFor: pid, players: [] },
    actions: [],
    autoPassRecommended: false,
  }));
  // Local monotonic stamp — the hoisted factory runs before imports, so it
  // can't call the adapter module's `nextSnapshotSeq`. Only ordering matters
  // to these assertions, and `seq` is never compared across clients.
  let seq = 0;
  return {
    initialize: vi.fn(async () => undefined),
    submitAction: vi.fn(async (_action: unknown) => ({ events: [] })),
    submitInteraction: vi.fn(async (_submission: unknown) => ({ events: [] })),
    previewInteraction: vi.fn(async (request: { requestId: string }, _actor: number) => ({
      requestId: request.requestId,
      interactionId: "interaction-1",
      status: { type: "confirmable" },
      progress: { selected: 3, minimum: 1, maximum: 3, aggregate: 6, confirmable: true },
      outcome: "advanced",
      summaries: ["confirmAvailable", "progress"],
    })),
    checkDeckCompatibility,
    evaluateDeckFormatGate,
    admitDeckPrintings,
    decodeDeckSleeve,
    getState,
    getLegalActions,
    /**
     * Reads through the SAME `getState`/`getLegalActions` mocks the tests
     * script with `mockResolvedValueOnce`, so a host AI-loop iteration consumes
     * exactly the two `getState` values it always did (loop-top read + the
     * post-submit pair read) and every scripted sequence still lines up.
     */
    getSnapshot: vi.fn(async () => ({
      state: await getState(),
      legalResult: await getLegalActions(),
      seq: ++seq,
    })),
    getLegalActionsForViewer: vi.fn(async (_pid: number) => ({
      actions: [],
      autoPassRecommended: false,
    })),
    getFilteredState: vi.fn(async (pid: number) => ({
      filteredFor: pid,
      players: [],
    })),
    getViewerSnapshot,
    getViewerTransitionSnapshot: vi.fn(async (pid: number, events: unknown[]) => ({
      ...(await getViewerSnapshot(pid)),
      events,
    })),
    getAiActionProposal: vi.fn(async (_difficulty: string, _playerId: number) => null),
    getAiLoopKeyProposal: vi.fn(async (_seats: readonly number[]) => null as unknown),
    submitAiActionProposal: vi.fn(async () => ({
      status: "applied",
      result: { events: [], log_entries: [] },
    })),
    exportPersistenceState: vi.fn(async () => JSON.stringify({ players: [], objects: {} })),
    driveContest: vi.fn(async (..._args: unknown[]) => ({
      step: "Unchanged",
      events: [],
      log_entries: [],
      contest: null as { id: number; players: [number, number] } | null,
    })),
    resumeMultiplayerHostState: vi.fn<() => Promise<RestoredGameStateResult>>(async () => ({
      snapshot: {
        state: { players: [], objects: {}, waiting_for: { type: "Priority", data: { player: 0 } } } as unknown as GameState,
        legalResult: { actions: [], autoPassRecommended: false },
        seq: 1,
      },
      presentation: {
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      },
    })),
    projectSeatView: vi.fn(async (stateJson: string) => {
      const state = JSON.parse(stateJson) as {
        seats: Array<{ type: string }>;
        format: FormatConfig;
        gameStarted: boolean;
      };
      return {
        seats: state.seats,
        format: state.format,
        teamInfo: state.format.team_based
          ? state.seats.map((_seat, seatIndex) => ({
            teamIndex: Math.floor(seatIndex / 2),
            positionInTeam: seatIndex % 2,
          }))
          : undefined,
        isFull: state.seats.every((seat) => seat.type !== "WaitingHuman"),
        gameStarted: state.gameStarted,
      };
    }),
    applySeatMutation: vi.fn(async (_stateJson: string, _mutationJson: string) => ({
      state: {
        seats: [{ type: "HostHuman" }, { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } }],
        tokens: ["host", ""],
        format: {
          format: "Standard",
          starting_life: 20,
          min_players: 2,
          max_players: 2,
          deck_size: { type: "Minimum", data: 60 },
          singleton: false,
          command_zone: false,
          commander_damage_threshold: null,
          range_of_influence: null,
          team_based: false,
          uses_commander: false,
          allow_debug_actions: false,
        },
        gameStarted: false,
      },
      delta: {
        mutatedSeats: [1],
        invalidatedTokens: [],
        removedAi: [],
        newAi: [[1, "Medium", { main_deck: [], sideboard: [], commander: [] }]],
        renumbering: null,
        nowStarted: false,
      },
    })),
    /**
     * The host's atomic claim: the engine refuses an occupied engine and takes
     * the multiplayer flag in this one call. Default "the engine accepted" — a
     * real engine with nothing installed answers the same way.
     */
    initializeMultiplayerHostGame: vi.fn(async () => ({ events: [] })),
    setMultiplayerMode: vi.fn(async (_enabled: boolean) => undefined),
    /**
     * Replaces the bare `dispose()` the host used to call on its engine.
     * Shared by every mock instance: assertions read the `claimed` argument.
     */
    releaseHostSession: vi.fn(async (_claimed: boolean) => undefined),
    clearHostedGame: vi.fn(async () => undefined),
    setAiDecisionDiagnosticsEnabled: vi.fn(),
    subscribeAiDecisionDiagnostics: vi.fn(() => () => {}),
    requestTakeback: vi.fn(async (_actor: number, _aiPlayers: number[]): Promise<TakebackReply> => ({ status: "recorded" })),
    respondTakeback: vi.fn(async (_actor: number, _approve: boolean, _aiPlayers: number[]): Promise<TakebackReply> => ({ status: "recorded" })),
    cancelTakeback: vi.fn(async (_actor: number): Promise<TakebackReply> => ({ status: "recorded" })),
    pendingTakeback: vi.fn(async (): Promise<TakebackVote | null> => null),
  };
});

const nativeWebSocketMocks = vi.hoisted(() => {
  const openSockets = new Set<number>();
  const sentActions: Array<{ playerId: number; action: unknown; actor: number }> = [];
  const preSendRejections: number[] = [];
  const defaultSnapshot = (): EngineSnapshot => ({
    state: { players: [], objects: {}, eliminated_players: [], waiting_for: { type: "Priority", data: { player: 0 } } } as unknown as GameState,
    legalResult: { actions: [], autoPassRecommended: false },
    seq: 1,
  });
  return {
    real: false,
    settledRevisions: new Map<number, number>(),
    initializePregame: vi.fn(),
    waitForPlayerSlots: vi.fn(),
    waitForGameStarted: vi.fn(async () => undefined),
    onEvent: vi.fn(),
    sendAbandonGame: vi.fn(),
    sendSeatMutation: vi.fn(),
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => defaultSnapshot()),
    submitContestClick: vi.fn(),
    submitAction: vi.fn(async (playerId: number | null, action: unknown, actor: number) => {
      // Match WebSocketAdapter's pre-send guard while keeping an attached
      // NativeP2PBridge client addressable after its socket closes.
      if (playerId === null || !openSockets.has(playerId)) {
        preSendRejections.push(playerId ?? -1);
        throw new Error("WebSocket not connected");
      }
      sentActions.push({ playerId, action, actor });
      return { events: [] };
    }),
    openSockets,
    sentActions,
    preSendRejections,
    dispose: vi.fn(),
    // Plain functions, not vi.fns: a vi.fn's result tracking handles the promise it returns.
    parkSlots: undefined as ((client: object) => Promise<never>) | undefined,
    parkStarted: undefined as ((client: object) => Promise<never>) | undefined,
  };
});

const nativeTerminalMocks = vi.hoisted(() => ({
  bootstrap: vi.fn(async (
    _serverUrl?: string,
    _key?: { game_code: string; generation: number },
    _playerToken?: string,
    _requestId?: string,
  ): Promise<FullTerminalDelivery | null> => null),
  acknowledge: vi.fn(async (
    _serverUrl?: string,
    _deliveryId?: string,
    _credential?: string,
  ) => true),
}));

vi.mock("../ws-adapter", async (original) => {
  const actual = await original<typeof import("../ws-adapter")>();
  return { ...actual,
  bootstrapFullTerminalDelivery: nativeTerminalMocks.bootstrap,
  acknowledgeFullTerminalDelivery: nativeTerminalMocks.acknowledge,
  WebSocketAdapter: vi.fn().mockImplementation(function (...args: ConstructorParameters<typeof actual.WebSocketAdapter>) {
    if (nativeWebSocketMocks.real) return new actual.WebSocketAdapter(...args);
    let playerId: number | null = null;
    return {
      get playerId() {
        return playerId;
      },
      get lastSettledRevision() {
        return playerId === null ? null : nativeWebSocketMocks.settledRevisions.get(playerId) ?? null;
      },
      async initializePregame() {
        const attachment = await nativeWebSocketMocks.initializePregame.call(this);
        playerId = attachment.playerId;
        if (playerId !== null) nativeWebSocketMocks.openSockets.add(playerId);
        return attachment;
      },
      waitForPlayerSlots(this: object) {
        return nativeWebSocketMocks.parkSlots?.(this) ?? nativeWebSocketMocks.waitForPlayerSlots();
      },
      waitForGameStarted(this: object) {
        return nativeWebSocketMocks.parkStarted?.(this) ?? nativeWebSocketMocks.waitForGameStarted();
      },
      submitAction: (action: unknown, actor: number) =>
        nativeWebSocketMocks.submitAction(playerId, action, actor),
      submitContestClick: (contest: number, seq: number) =>
        nativeWebSocketMocks.submitContestClick(playerId, contest, seq),
      onEvent: nativeWebSocketMocks.onEvent,
      sendAbandonGame: nativeWebSocketMocks.sendAbandonGame,
      sendSeatMutation: nativeWebSocketMocks.sendSeatMutation,
      getSnapshot: nativeWebSocketMocks.getSnapshot,
      dispose(this: object) {
        if (playerId !== null) nativeWebSocketMocks.openSockets.delete(playerId);
        return nativeWebSocketMocks.dispose.call(this);
      },
    };
  }),
};
});

vi.mock("../../services/nativeEngineSocket", () => ({ NativeEngineSocket: class { constructor() { return new AuditSocket(); } } }));

// Only the socket boundary is fake: all four adapter/session layers stay real.
class AuditSocket extends EventTarget {
  static sockets: AuditSocket[] = [];
  readyState = 1;
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror = null;
  onopen = null;
  sent: Array<{ type: string; command_id?: number; data?: { action?: GameAction } }> = [];
  constructor() { super(); AuditSocket.sockets.push(this); }
  send(text: string) { this.sent.push(JSON.parse(text)); }
  frame(type: string, data: unknown, command_id?: number) {
    this.onmessage?.({ data: JSON.stringify({ type, data, command_id }) });
  }
  close() { this.readyState = 3; }
}

const mockSubmitAction = mocks.submitAction;
const mockSubmitInteraction = mocks.submitInteraction;
const mockCheckDeckCompatibility = mocks.checkDeckCompatibility;
const mockEvaluateDeckFormatGate = mocks.evaluateDeckFormatGate;
const mockGetSnapshot = mocks.getSnapshot as unknown as AsyncMockWithResolvedValueOnce;
const mockGetViewerSnapshot = mocks.getViewerSnapshot;
const mockGetViewerTransitionSnapshot = mocks.getViewerTransitionSnapshot;
const mockInitializeHostGame = mocks.initializeMultiplayerHostGame;
const mockSetMultiplayerMode = mocks.setMultiplayerMode;
const mockProjectSeatView = mocks.projectSeatView;
interface AsyncMockWithResolvedValueOnce {
  mockClear: () => void;
  mockResolvedValueOnce: (value: unknown) => AsyncMockWithResolvedValueOnce;
  mockResolvedValue: (value: unknown) => AsyncMockWithResolvedValueOnce;
  mockRejectedValueOnce: (value: unknown) => AsyncMockWithResolvedValueOnce;
}
const mockGetState = mocks.getState as unknown as AsyncMockWithResolvedValueOnce;
const mockGetAiActionProposal = mocks.getAiActionProposal as unknown as AsyncMockWithResolvedValueOnce;
const mockSubmitAiActionProposal = mocks.submitAiActionProposal as unknown as AsyncMockWithResolvedValueOnce;

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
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

function remoteState(label: string): GameState {
  return {
    label,
    turn_number: 1,
    active_player: 0,
    priority_player: 0,
    phase: "PreCombatMain",
    players: [],
    objects: {},
    waiting_for: { type: "Priority", data: { player: 0 } },
  } as unknown as GameState;
}

function projectSeatViewFromState(stateJson: string) {
  const state = JSON.parse(stateJson) as {
    seats: Array<{ type: string }>;
    format: FormatConfig;
    gameStarted: boolean;
  };
  return {
    seats: state.seats,
    format: state.format,
    teamInfo: state.format.team_based
      ? state.seats.map((_seat, seatIndex) => ({
        teamIndex: Math.floor(seatIndex / 2),
        positionInTeam: seatIndex % 2,
      }))
      : undefined,
    isFull: state.seats.every((seat) => seat.type !== "WaitingHuman"),
    gameStarted: state.gameStarted,
  };
}

async function flushPromises(iterations = 5): Promise<void> {
  for (let i = 0; i < iterations; i++) {
    await Promise.resolve();
  }
}

// `getHostAdapter` is how the host acquires its engine (shared worker on
// memory-constrained devices, a private one everywhere else). Both exports
// hand back the same instance shape here — the branch itself is exercised
// against the real module in `wasm-adapter.test.ts`.
vi.mock("../wasm-adapter", () => {
  const createEngine = () => ({
    initialize: mocks.initialize,
    initializeMultiplayerHostGame: mocks.initializeMultiplayerHostGame,
    submitAction: mocks.submitAction,
    submitInteraction: mocks.submitInteraction,
    previewInteraction: mocks.previewInteraction,
    checkDeckCompatibility: mocks.checkDeckCompatibility,
    evaluateDeckFormatGate: mocks.evaluateDeckFormatGate,
    // Local deck submission still checks art-only sidecars before sending them.
    checkDeckPrintingsBounds: vi.fn(async () => undefined),
    admitDeckPrintings: mocks.admitDeckPrintings,
    decodeDeckSleeve: mocks.decodeDeckSleeve,
    getCardFaceData: ownerArt.face,
    getState: mocks.getState,
    getLegalActions: mocks.getLegalActions,
    getSnapshot: mocks.getSnapshot,
    getLegalActionsForViewer: mocks.getLegalActionsForViewer,
    getFilteredState: mocks.getFilteredState,
    getViewerSnapshot: mocks.getViewerSnapshot,
    getViewerTransitionSnapshot: mocks.getViewerTransitionSnapshot,
    getAiActionProposal: mocks.getAiActionProposal,
    getAiLoopKeyProposal: mocks.getAiLoopKeyProposal,
    submitAiActionProposal: mocks.submitAiActionProposal,
    exportPersistenceState: mocks.exportPersistenceState,
    driveContest: mocks.driveContest,
    resumeMultiplayerHostState: mocks.resumeMultiplayerHostState,
    applySeatMutation: mocks.applySeatMutation,
    projectSeatView: mocks.projectSeatView,
    setMultiplayerMode: mocks.setMultiplayerMode,
    releaseHostSession: mocks.releaseHostSession,
    clearHostedGame: mocks.clearHostedGame,
    setAiDecisionDiagnosticsEnabled: mocks.setAiDecisionDiagnosticsEnabled,
    subscribeAiDecisionDiagnostics: mocks.subscribeAiDecisionDiagnostics,
    requestTakeback: mocks.requestTakeback,
    respondTakeback: mocks.respondTakeback,
    cancelTakeback: mocks.cancelTakeback,
    pendingTakeback: mocks.pendingTakeback,
    dispose: vi.fn(),
  });
  return {
    WasmAdapter: vi.fn().mockImplementation(createEngine),
    getHostAdapter: vi.fn(createEngine),
    getSharedAdapter: vi.fn(createEngine),
    createHostSessionOwner: vi.fn(() => Symbol("test-host-session-owner")),
  };
});

// Stub crypto.randomUUID for deterministic token assertions
const mockInitialize = mocks.initialize;
let uuidCounter = 0;
beforeEach(() => {
  uuidCounter = 0;
  nativeWebSocketMocks.real = false;
  AuditSocket.sockets = [];
  vi.spyOn(crypto, "randomUUID").mockImplementation(
    () => `token-${++uuidCounter}` as `${string}-${string}-${string}-${string}-${string}`,
  );
  mockInitialize.mockClear();
  mockSubmitAction.mockClear();
  mockCheckDeckCompatibility.mockClear();
  mockEvaluateDeckFormatGate.mockClear();
  // `mockReset`, then a resolving default: a pending or rejecting override must
  // never leak into the next test's admission.
  mocks.admitDeckPrintings.mockReset();
  mocks.admitDeckPrintings.mockImplementation(async (printings) => printings ?? []);
  mocks.decodeDeckSleeve.mockReset();
  mockGetViewerSnapshot.mockReset();
  mockGetViewerSnapshot.mockImplementation(async (pid: number) => ({
    state: { filteredFor: pid, players: [] },
    actions: [],
    autoPassRecommended: false,
  }));
  mockGetViewerTransitionSnapshot.mockReset();
  mockGetViewerTransitionSnapshot.mockImplementation(async (pid: number, events: unknown[]) => ({
    ...(await mockGetViewerSnapshot(pid)),
    events,
  }));
  mockSetMultiplayerMode.mockClear();
  mockProjectSeatView.mockClear();
  mocks.getState.mockReset();
  mocks.getState.mockImplementation(async () => ({
    players: [],
    objects: {},
    waiting_for: { type: "Priority", data: { player: 0 } },
  }));
  mockGetAiActionProposal.mockClear();
  mockSubmitAiActionProposal.mockClear();
  mocks.exportPersistenceState.mockReset();
  mocks.exportPersistenceState.mockResolvedValue(JSON.stringify({ players: [], objects: {} }));
  mocks.resumeMultiplayerHostState.mockReset();
  mocks.resumeMultiplayerHostState.mockResolvedValue({
    snapshot: {
      state: { players: [], objects: {}, waiting_for: { type: "Priority", data: { player: 0 } } } as unknown as GameState,
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 1,
    },
    presentation: {
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      },
  });
  persistenceMocks.clearGame.mockReset();
  persistenceMocks.clearGame.mockResolvedValue(undefined);
  persistenceMocks.clearGameStrict.mockReset();
  persistenceMocks.clearGameStrict.mockResolvedValue(undefined);
  persistenceMocks.clearFullTerminalCleanupStrict.mockReset();
  persistenceMocks.clearFullTerminalCleanupStrict.mockResolvedValue(undefined);
  persistenceMocks.clearP2PHostSession.mockReset();
  persistenceMocks.clearP2PHostSession.mockResolvedValue(undefined);
  persistenceMocks.saveGame.mockReset();
  persistenceMocks.saveGame.mockResolvedValue(undefined);
  persistenceMocks.saveFullTerminalCleanupStrict.mockReset();
  persistenceMocks.saveFullTerminalCleanupStrict.mockResolvedValue(undefined);
  persistenceMocks.saveP2PHostSession.mockReset();
  persistenceMocks.saveP2PHostSession.mockResolvedValue(undefined);
  persistenceMocks.saveResumableGameStrict.mockReset();
  persistenceMocks.saveResumableGameStrict.mockResolvedValue(undefined);
  terminalMocks.clearP2PTerminalResult.mockReset();
  terminalMocks.clearP2PTerminalResult.mockResolvedValue(undefined);
  terminalMocks.commitP2PTerminalResult.mockReset();
  terminalMocks.commitP2PTerminalResult.mockResolvedValue(true);
  mocks.setAiDecisionDiagnosticsEnabled.mockClear();
  mocks.subscribeAiDecisionDiagnostics.mockClear();
  // `mockReset`, not `mockClear`: these two carry per-test
  // `mockResolvedValueOnce`/`mockRejectedValueOnce` overrides, and only
  // `mockReset` drops an unconsumed one (a test that throws before consuming it
  // would otherwise leak a rejecting host-start into the next test). Both are
  // `vi.fn(impl)`, so the reset restores their default implementations.
  mocks.initializeMultiplayerHostGame.mockReset();
  mocks.releaseHostSession.mockReset();
  mocks.requestTakeback.mockReset();
  mocks.respondTakeback.mockReset();
  mocks.cancelTakeback.mockReset();
  mocks.pendingTakeback.mockReset();
  nativeWebSocketMocks.initializePregame.mockReset();
  nativeWebSocketMocks.waitForPlayerSlots.mockReset();
  nativeWebSocketMocks.waitForGameStarted.mockReset();
  nativeWebSocketMocks.submitAction.mockReset();
  nativeWebSocketMocks.openSockets.clear();
  nativeWebSocketMocks.settledRevisions.clear();
  nativeWebSocketMocks.sentActions.length = 0;
  nativeWebSocketMocks.preSendRejections.length = 0;
  nativeWebSocketMocks.onEvent.mockClear();
  nativeWebSocketMocks.sendAbandonGame.mockReset();
  nativeWebSocketMocks.sendSeatMutation.mockReset();
  nativeWebSocketMocks.getSnapshot.mockReset();
  nativeWebSocketMocks.getSnapshot.mockImplementation(async () => ({
    state: { players: [], objects: {}, eliminated_players: [], waiting_for: { type: "Priority", data: { player: 0 } } } as unknown as GameState,
    legalResult: { actions: [], autoPassRecommended: false },
    seq: 1,
  }));
  nativeWebSocketMocks.dispose.mockClear();
  nativeTerminalMocks.bootstrap.mockReset();
  nativeTerminalMocks.bootstrap.mockResolvedValue(null);
  nativeTerminalMocks.acknowledge.mockReset();
  nativeTerminalMocks.acknowledge.mockResolvedValue(true);
});

afterEach(() => {
  // `clearAllMocks` (not `restoreAllMocks`) — restoring would un-mock the
  // hoisted `vi.mock("../wasm-adapter")` and break subsequent tests.
  vi.clearAllMocks();
});

interface FakePeer {
  on(event: string, handler: (conn: DataConnection) => void): void;
  off(event: string, handler: (conn: DataConnection) => void): void;
  connect(): DataConnection;
  destroy(): void;
}

function createFakePeer(): {
  peer: FakePeer;
  onGuestConnected: (handler: (conn: DataConnection) => void) => () => void;
  emitConnection: (conn: DataConnection) => void;
} {
  const handlers = new Set<(conn: DataConnection) => void>();
  return {
    peer: {
      on() {},
      off() {},
      connect() {
        throw new Error("not used in tests");
      },
      destroy() {},
    },
    onGuestConnected(handler) {
      handlers.add(handler);
      return () => handlers.delete(handler);
    },
    emitConnection(conn) {
      for (const h of handlers) h(conn);
    },
  };
}

/** Read the actual outgoing request; fail rather than silently use an older frame. */
async function lastRequestId(conn: FakeDataConnection, type: "action" | "interaction", after = 0): Promise<number> {
  for (let attempt = 0; attempt < 100; attempt++) {
    const messages = await conn.getSentMessages();
    for (let index = messages.length - 1; index >= 0; index--) {
      const message = messages[index];
      if (typeof message !== "object" || message === null || !("type" in message) || message.type !== type) continue;
      if ("requestId" in message && typeof message.requestId === "number" && message.requestId > after) {
        return message.requestId;
      }
    }
    await flushPromises();
  }
  throw new Error(`No outgoing ${type} request after ${after}`);
}

// FakeDataConnection doesn't model `open` — extend it for adapter tests where
// the adapter awaits `conn.on("open", ...)` before wrapping in a PeerSession.
class FakeOpenableConnection extends FakeDataConnection {
  private openHandlers = new Set<() => void>();
  override on(event: string, handler: (...args: unknown[]) => void): this {
    if (event === "open") {
      this.openHandlers.add(handler as () => void);
      return this;
    }
    return super.on(event, handler);
  }
  fireOpen() {
    for (const h of this.openHandlers) h();
  }

  /**
   * Every `state_ack` this fake fed back to the host, in emission order.
   * Harness-only bookkeeping: the host's own record (`guestAckedRevisions`) is
   * private, so this is the only direct observation point for what the seat
   * acknowledged, as opposed to what the host did about it.
   */
  readonly acksSent: P2PMessage[] = [];
  readonly terminalReceiptsSent: P2PMessage[] = [];

  /**
   * Stop auto-acking. Callable at any point — including before
   * `initializeGame` — so a test can model a seat that never acknowledges
   * anything, not merely one that stops mid-game.
   */
  stopAcking() {
    this.acking = false;
  }

  /** Resume auto-acking after `stopAcking()`, so a test can show a seat that
   *  missed a window and then recovers. */
  resumeAcking() {
    this.acking = true;
  }

  stopReceipting() {
    this.receipting = false;
  }

  resumeReceipting() {
    this.receipting = true;
  }

  /**
   * Default ON: a real guest acks every state-bearing frame it applies, and a
   * seat that never acks reads as permanently behind. Defaulting off would
   * change behavior in tests that have nothing to do with acknowledgement.
   */
  private acking = true;
  private appliedRevision: number | null = null;
  private receipting = true;

  /**
   * The frame type after which this channel stops taking bytes, or `null`.
   * Consumed once.
   */
  private refuseAfter: P2PMessage["type"] | null = null;

  /**
   * Model a channel that REFUSES bytes — `open = false`, so `PeerSession.send`
   * resolves FALSE with no `close` event. `trySend` gates on `conn.open` both
   * before and inside its queue and returns false at either gate without
   * calling `handleDisconnect`, which is what makes this distinct from a `send`
   * that THROWS (the only other failure the base fake can produce): a throw
   * does call `handleDisconnect`, dropping the seat into `disconnectedSeats`
   * where the sweep skips it — a different scenario entirely.
   *
   * What this is NOT is peerjs PARKING a frame past its buffered-amount
   * budget. `_bufferedSend` returns `undefined` unconditionally and `trySend`
   * returns `true` after any non-throwing `conn.send`, so a parked frame
   * resolves TRUE and is indistinguishable from a delivered one at this
   * boundary. That is exactly why the ADVANCE signal is the guest's own
   * `state_ack` rather than the send result. The residual it leaves is
   * A durable `terminal_result_receipt` is modeled separately below; channel
   * acceptance itself is not treated as persistence.
   *
   * The refusal starts AFTER the named frame has been sent and acked, so the
   * seat is provably current on state when its next frame is refused.
   * `reopen()` restores the channel.
   */
  refuseSendsAfter(type: P2PMessage["type"]) {
    this.refuseAfter = type;
  }

  reopen() {
    this.open = true;
  }

  protected override onDecodedSend(msg: P2PMessage): void {
    // `FakeDataConnection.onDecodedSend` documents that an override MUST call
    // super, so the base keep-alive `pong` reply survives. No test in this file
    // currently fails without it — no seat here holds an open channel for a
    // full 10s of fake time — but an override that silently models a dead peer
    // is a trap for the next test that does.
    super.onDecodedSend(msg);
    this.ackDecodedSend(msg);
    this.receiptDecodedSend(msg);
    if (this.refuseAfter !== null && this.refuseAfter === msg.type) {
      this.refuseAfter = null;
      this.open = false;
    }
  }

  private ackDecodedSend(msg: P2PMessage): void {
    if (!this.acking) return;
    // A decode `.then` from a pre-close send can settle AFTER
    // `simulateClose()`; dispatching an ack into a torn-down session would
    // model something a real guest never does.
    if (!this.open) return;
    if (
      msg.type !== "game_setup"
      && msg.type !== "state_update"
      && msg.type !== "reconnect_ack"
      && msg.type !== "state_withheld"
    ) {
      return;
    }
    // `revision` is optional on `state_update` and `reconnect_ack`; only
    // `game_setup` always carries one. An ack without a revision is not a
    // frame a real guest could produce.
    if (msg.revision == null) return;
    const completedRequestId = msg.type === "state_update" || msg.type === "state_withheld"
      ? msg.completedRequestId ?? msg.requestId
      : undefined;
    this.appliedRevision = this.appliedRevision === null
      ? msg.revision
      : Math.max(this.appliedRevision, msg.revision);
    const ack = {
      type: "state_ack" as const,
      revision: msg.revision,
      ...(completedRequestId !== undefined ? { completedRequestId } : {}),
      // A real guest stamps `authority` on every outbound frame, so an
      // unstamped ack would skip the host's pre-switch authority guard.
      ...(msg.authority ? { authority: msg.authority } : {}),
    };
    this.acksSent.push(ack);
    // Enqueue on the inherited drain so `getSentMessages()` reaches the
    // fixed point: an ack can provoke host sends, which enqueue more decodes.
    // The `.catch` prevents an unhandled rejection when a test never awaits
    // `getSentMessages()`, but it must stay LOUD: a silently dropped ack makes
    // a seat read as un-acked, which would let a redelivery test pass for the
    // wrong reason.
    this.pendingDecodes.push(
      this.simulateData(ack).catch((e) => {
        console.warn("[FakeOpenableConnection] auto-ack dispatch failed:", e);
      }),
    );
  }

  private receiptDecodedSend(msg: P2PMessage): void {
    if (
      !this.receipting
      || !this.open
      || msg.type !== "terminal_result"
      || !msg.authority
      || this.appliedRevision !== msg.result.revision
    ) return;
    const receipt: P2PMessage = {
      type: "terminal_result_receipt",
      result: msg.result,
      authority: msg.authority,
    };
    this.terminalReceiptsSent.push(receipt);
    this.pendingDecodes.push(
      this.simulateData(receipt).catch((e) => {
        console.warn("[FakeOpenableConnection] auto terminal receipt dispatch failed:", e);
      }),
    );
  }
}

function twoHeadedGiantConfig(): FormatConfig {
  return {
    format: "TwoHeadedGiant",
    starting_life: 30,
    min_players: 4,
    max_players: 4,
    deck_size: { type: "Minimum", data: 60 },
    singleton: false,
    command_zone: false,
    commander_damage_threshold: null,
    poison_counter_threshold: null,
    range_of_influence: null,
    team_based: true,
    sideboard_policy: { type: "Unlimited" },
    default_deck_copy_limit: { type: "Unlimited" },
    uses_commander: false,
    allow_debug_actions: false,
  };
}

/**
 * An active Custom-format config, shaped exactly as the engine's
 * `FormatConfig::for_custom_rules` derives it from a saved Axis-A definition:
 * `format` is the `"Custom:<id>"` wire string, and `custom_rules.id` matches.
 * `CustomFormatId(0)` is the reserved lobby-save sentinel every Axis-A save
 * carries.
 */
function customFormatConfig(): FormatConfig {
  return {
    format: "Custom:0",
    starting_life: 20,
    min_players: 2,
    max_players: 2,
    deck_size: { type: "Minimum", data: 60 },
    singleton: false,
    command_zone: false,
    commander_damage_threshold: null,
    poison_counter_threshold: 10,
    range_of_influence: null,
    team_based: false,
    sideboard_policy: { type: "Limited", data: 15 },
    default_deck_copy_limit: { type: "UpTo", data: 4 },
    uses_commander: false,
    supplies_fixed_deck: false,
    allow_debug_actions: false,
    custom_rules: {
      id: 0,
      structural: {
        starting_life: 20,
        min_players: 2,
        max_players: 2,
        deck_size: { type: "Minimum", data: 60 },
        singleton: false,
        command_zone_mode: "Disabled",
        range_of_influence: null,
        team_based: false,
        sideboard_policy: { type: "Limited", data: 15 },
        default_deck_copy_limit: { type: "UpTo", data: 4 },
      },
      legality: {
        legal_sets: null,
        banned: [],
        restricted: [],
        legacy: {
          mana_burn: "Modern",
          damage_timing: "Modern",
          wish_scope: "PostM10SideboardOnly",
          legend_rule_scope: "Modern",
        },
      },
    },
  };
}

function commanderConfig(): FormatConfig {
  return {
    format: "Commander",
    starting_life: 40,
    min_players: 2,
    max_players: 6,
    deck_size: { type: "Exactly", data: 100 },
    singleton: true,
    command_zone: true,
    commander_damage_threshold: 21,
    poison_counter_threshold: 10,
    range_of_influence: null,
    team_based: false,
    sideboard_policy: { type: "Forbidden" },
    default_deck_copy_limit: { type: "UpTo", data: 1 },
    uses_commander: true,
    allow_debug_actions: false,
  };
}

/**
 * CR 903.13f: Commander Draft deck construction, which differs from Commander
 * in the two ways that show here — at least 60 cards with no maximum (1), and
 * any number of same-named cards from the drafted pool (2).
 *
 * Spelled out locally rather than imported: the real value lives in
 * `FORMAT_DEFAULTS` (`stores/multiplayerStore.ts`), which this suite does not
 * import and which is itself derived from the engine's format registry at
 * runtime. What the cases below need from it is only that a `formatConfig` is
 * present — that is what arms `validateGuestDeck` — and that its format is
 * `CommanderDraft`.
 */
function commanderDraftConfig(): FormatConfig {
  return {
    ...commanderConfig(),
    format: "CommanderDraft",
    deck_size: { type: "Minimum", data: 60 },
    singleton: false,
    default_deck_copy_limit: { type: "Unlimited" },
  };
}

function makeHost(
  playerCount: number,
  gracePeriodMs = 5_000,
  formatConfig?: FormatConfig,
  persistence?: { gameId: string; roomCode: string },
  matchConfig?: MatchConfig,
) {
  const { peer, onGuestConnected, emitConnection } = createFakePeer();
  const hostDeck = {
    player: { main_deck: ["Mountain"], sideboard: [] },
    opponent: { main_deck: ["Forest"], sideboard: [] },
    ai_decks: [],
  };
  const adapter = new P2PHostAdapter(
    hostDeck,
    peer as unknown as Peer,
    onGuestConnected,
    playerCount,
    formatConfig,
    matchConfig,
    gracePeriodMs,
    undefined,
    true,
    undefined,
    persistence,
  );
  return { adapter, emitConnection };
}

/** Puts a host past Start without dealing a game, for tests of what a started host does. */
function markStarted(adapter: P2PHostAdapter): void {
  (adapter as unknown as { commitStart: () => void }).commitStart();
}

function makeResumedHost(sessionOverrides: Partial<PersistedP2PHostSession> = {}) {
  const { peer, onGuestConnected, emitConnection } = createFakePeer();
  const hostDeck = {
    player: { main_deck: ["Mountain"], sideboard: [] },
    opponent: { main_deck: ["Forest"], sideboard: [] },
    ai_decks: [],
  };
  const persistedSession = {
    gameId: "resume-game",
    roomCode: "ABCDE",
    sessionKey: "resume-session",
    useBroker: false,
    playerTokens: { 1: "guest-token" },
    guestDecks: { 1: { main_deck: ["Forest"], sideboard: [] } },
    kickedTokens: [],
    eliminatedSeats: [],
    playerCount: 2,
    hostDeckData: hostDeck,
    gameStarted: true,
    ...sessionOverrides,
  };
  const adapter = new P2PHostAdapter(
    hostDeck,
    peer as unknown as Peer,
    onGuestConnected,
    2,
    undefined,
    undefined,
    5_000,
    undefined,
    true,
    undefined,
    {
      gameId: "resume-game",
      roomCode: "ABCDE",
      resumeData: { state: { persisted: true } as unknown as PersistedGameState, session: persistedSession },
    },
  );
  return { adapter, emitConnection };
}

function makeNativeHost(
  playerCount = 2,
  persistence?: { gameId: string; roomCode: string },
  formatConfig: FormatConfig = commanderConfig(),
) {
  const { peer, onGuestConnected, emitConnection } = createFakePeer();
  const adapter = new P2PHostAdapter(
    {
      player: { main_deck: ["Mountain"], sideboard: [] },
      opponent: { main_deck: ["Forest"], sideboard: [] },
      ai_decks: [],
    },
    peer as unknown as Peer,
    onGuestConnected,
    playerCount,
    formatConfig,
    undefined,
    5_000,
    undefined,
    true,
    undefined,
    persistence,
    {},
  );
  return { adapter, emitConnection };
}

function makeNativeResumeHost(options: {
  eliminatedSeats?: number[];
  kickedTokens?: string[];
  state?: GameState;
  terminalResult?: P2PTerminalResult;
} = {}) {
  const { peer, onGuestConnected, emitConnection } = createFakePeer();
  const hostDeckData = {
    player: { main_deck: ["Mountain"], sideboard: [] },
    opponent: { main_deck: ["Forest"], sideboard: [] },
    ai_decks: [],
  };
  const fullKey = { game_code: "native-game", generation: 1 };
  const session = {
    gameId: "native-resume",
    roomCode: "ABCDE",
    sessionKey: "native-resume-session",
    useBroker: false,
    playerTokens: { 0: "native-host-token", 1: "native-guest-token" },
    guestDecks: {},
    kickedTokens: options.kickedTokens ?? [],
    eliminatedSeats: options.eliminatedSeats ?? [],
    playerCount: 2,
    hostDeckData,
    gameStarted: true,
    nativeSession: {
      gameCode: "native-game",
      fullKey,
      playerTokens: { 0: "native-host-token", 1: "native-guest-token" },
    },
  };
  nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
  nativeWebSocketMocks.initializePregame
    .mockResolvedValueOnce({ playerId: 0, playerToken: "native-host-token", gameCode: "native-game", fullKey })
    .mockResolvedValueOnce({ playerId: 1, playerToken: "native-guest-token", gameCode: "native-game", fullKey });
  nativeWebSocketMocks.getSnapshot.mockResolvedValue({
    state: options.state ?? remoteState("native resumed state"),
    legalResult: { actions: [], autoPassRecommended: false },
    seq: 1,
  });
  const adapter = new P2PHostAdapter(
    hostDeckData,
    peer as unknown as Peer,
    onGuestConnected,
    2,
    commanderConfig(),
    undefined,
    5_000,
    undefined,
    true,
    undefined,
    {
      gameId: "native-resume",
      roomCode: "ABCDE",
      resumeData: {
        state: { persisted: true } as unknown as PersistedGameState,
        session,
        ...(options.terminalResult ? { terminalResult: options.terminalResult } : {}),
      },
    },
    {},
  );
  return { adapter, emitConnection };
}

const NATIVE_HOST_ATTACHMENT = {
  playerId: 0,
  playerToken: "native-host-token",
  gameCode: "native-game",
  fullKey: "native-full-key",
};

const P2P_WITHHELD_REASON = "The game state after this action is too large to send, so this board is out of date. A player can request a takeback of the last action from the game menu to continue (for a loop, take it with a smaller count).";

const NATIVE_GUEST_ATTACHMENT = {
  playerId: 1,
  playerToken: "native-guest-token",
  gameCode: "native-game",
  fullKey: "native-full-key",
};

async function joinGuest(
  emitConnection: (c: DataConnection) => void,
  msg:
    | { type: "guest_deck"; deckData: unknown; displayName?: string; wireProtocolVersion?: number }
    | { type: "reconnect"; playerToken: string; wireProtocolVersion?: number },
): Promise<FakeOpenableConnection> {
  const conn = new FakeOpenableConnection();
  emitConnection(conn as unknown as DataConnection);
  conn.fireOpen();
  // Explicit undefined exercises a missing-version frame; omitted fixture fields default to current.
  await conn.simulateData({ ...msg, wireProtocolVersion: "wireProtocolVersion" in msg ? msg.wireProtocolVersion : WIRE_PROTOCOL_VERSION });
  return conn;
}

describe("P2PHostAdapter — 3-4p multiplayer", () => {
  it("shares host-measured latency for both guests with every participant", async () => {
    const { adapter, emitConnection } = makeHost(3);
    const events = vi.fn();
    adapter.onEvent(events);
    await adapter.initialize();
    const first = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
    const second = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
    await first.simulateData({ type: "pong", timestamp: Date.now() - 42 });
    await second.simulateData({ type: "pong", timestamp: Date.now() - 120 });
    const latencies = { 0: 0, 1: 42, 2: 120 };
    expect(events).toHaveBeenLastCalledWith({ type: "playerLatencies", latencies });
    for (const conn of [first, second]) {
      expect(await conn.getSentMessages()).toContainEqual(expect.objectContaining({ type: "player_latencies", latencies }));
    }
    adapter.dispose();
  });
  beforeEach(() => {
    // `toFake` opt-in: keep `queueMicrotask` real so the binary wire-format
    // encode/decode chain (CompressionStream, Response.text) drives stream
    // backpressure callbacks correctly. Faking those would deadlock the
    // gzip path.
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it.each(["valid", "invalid"] as const)("retries reserved admission after a proof timeout and checks the next %s proof", async (proofKind) => {
    const endpoint = {
      roomId: "draft-endpoint-10000000-0000-4000-8000-000000000001",
      proofKey: "20000000-0000-4000-8000-000000000002",
    };
    const binding: DraftRoomBinding = {
      route: "OrdinaryLimited", roomCode: "ABCDE", lifetime: crypto.randomUUID(), hostEndpoint: endpoint,
      match: {
        podId: "pod", matchId: "match", round: 1, sessionKey: "match-session", lease: "lease",
        nonce: "nonce", revision: 1, matchAuthoritySeat: 0,
      },
      minimumDeckSize: 40, gameToPod: [0, 1], podToGame: { 0: 0, 1: 1 },
    };
    const hostPeerId = peerIdForRoom(endpoint.roomId);
    const guestPeerId = "returning-guest";
    const first = Object.assign(new FakeDataConnection(), { peer: hostPeerId });
    const retry = Object.assign(new FakeDataConnection(), { peer: hostPeerId });
    const peer = Object.assign(createFakePeer().peer, { id: guestPeerId, connect: vi.fn(() => retry) });
    const token = "retained-seat-token";
    const credential = "private-credential";
    const guest = new P2PGuestAdapter(
      { player: { main_deck: ["Forest"], sideboard: [] } }, peer as unknown as Peer,
      hostPeerId, first as unknown as DataConnection, token, undefined, credential,
      undefined, undefined, false, { playerId: 1, binding },
    );
    const events = vi.fn();
    guest.onEvent(events);
    const setup = guest.initializeGame();
    void setup.catch(() => {});
    const challengeWithoutAdmission = (conn: FakeDataConnection) => vi.waitFor(async () => {
      const sent = await conn.getSentMessages() as P2PMessage[];
      const challenge = sent.find((message) => message.type === "draft_room_challenge");
      if (!challenge) throw new Error("Expected the proof challenge");
      expect(sent).not.toContainEqual(expect.objectContaining({ type: "guest_deck" }));
      expect(sent).not.toContainEqual(expect.objectContaining({ type: "reconnect" }));
      expect(JSON.stringify(sent)).not.toContain(token);
      expect(JSON.stringify(sent)).not.toContain(credential);
      return challenge;
    });
    try {
      await guest.initialize();
      await challengeWithoutAdmission(first);
      await vi.advanceTimersByTimeAsync(RECONNECT_DIAL_TIMEOUT_MS + 1_000);
      expect(peer.connect).toHaveBeenCalledOnce();
      expect(events).toHaveBeenCalledWith({ type: "reconnecting", attempt: 1 });
      expect(events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "reconnectFailed" }));
      const { challenge } = await challengeWithoutAdmission(retry);
      const proof = proofKind === "valid"
        ? await draftRoomHostProof(binding, challenge, guestPeerId) : "0".repeat(64);
      await retry.simulateData({ type: "draft_room_proof", challenge, proof });
      if (proofKind === "invalid") {
        await expect(setup).rejects.toThrow("host proof");
        expect(await retry.getSentMessages()).not.toContainEqual(expect.objectContaining({ type: "reconnect" }));
        return;
      }
      await vi.waitFor(async () => expect(await retry.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "reconnect", playerToken: token,
      })));
      await retry.simulateData({
        type: "reconnect_ack", assignedPlayerId: 1, wireProtocolVersion: WIRE_PROTOCOL_VERSION,
        state: remoteState("restored"), legalActions: [], autoPassRecommended: false, manaPaymentShortcutActions: [],
        authority: { sessionKey: "restored-session", hostIncarnation: "restored-host" },
      });
      await expect(setup).resolves.toEqual({ events: [] });
      expect(events).toHaveBeenCalledWith(expect.objectContaining({ type: "bootstrapDelivered" }));
    } finally {
      guest.dispose();
    }
  });

  it("exposes decision diagnostics only on the browser WASM host", () => {
    const { adapter } = makeHost(2, 5_000, { ...commanderConfig(), allow_debug_actions: false });
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      createFakePeer().peer as unknown as Peer,
      "host-peer",
      new FakeDataConnection() as unknown as DataConnection,
    );

    expect(supportsAiDecisionDiagnostics(adapter)).toBe(true);
    expect(supportsAiDecisionDiagnostics(guest)).toBe(false);
    expect("setAiDecisionDiagnosticsEnabled" in P2PHostAdapter.prototype).toBe(false);
    if (supportsAiDecisionDiagnostics(adapter)) {
      adapter.setAiDecisionDiagnosticsEnabled(true);
    }
    expect(mocks.setAiDecisionDiagnosticsEnabled).toHaveBeenCalledWith(true);
  });

  it("exposes local diagnostics after native initialization falls back to WASM", async () => {
    const { adapter: nativeHost } = makeNativeHost();
    expect(supportsAiDecisionDiagnostics(nativeHost)).toBe(false);
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockRejectedValue(new Error("native unavailable"));

    await nativeHost.initialize();

    expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledOnce();
    expect(supportsAiDecisionDiagnostics(nativeHost)).toBe(true);
    if (supportsAiDecisionDiagnostics(nativeHost)) {
      nativeHost.setAiDecisionDiagnosticsEnabled(true);
      const listener = vi.fn();
      const unsubscribe = vi.fn();
      mocks.subscribeAiDecisionDiagnostics.mockReturnValueOnce(unsubscribe);

      const returnedUnsubscribe = nativeHost.subscribeAiDecisionDiagnostics(listener);

      expect(mocks.subscribeAiDecisionDiagnostics).toHaveBeenCalledWith(listener);
      expect(returnedUnsubscribe).toBe(unsubscribe);
      returnedUnsubscribe();
      expect(unsubscribe).toHaveBeenCalledOnce();
    }
    expect(mocks.setAiDecisionDiagnosticsEnabled).toHaveBeenCalledWith(true);
  });

  it("exposes authoritative export from every P2P host", async () => {
    const { adapter } = makeHost(2);

    expect(adapter.exportPersistenceState).toBeDefined();
    await expect(adapter.exportPersistenceState!()).resolves.toBe(
      JSON.stringify({ players: [], objects: {} }),
    );
    expect(mocks.exportPersistenceState).toHaveBeenCalledOnce();

    const { adapter: nativeHost } = makeNativeHost();
    expect(nativeHost.exportPersistenceState).toBeDefined();
  });

  it("exposes local diagnostics after native guest attachment falls back to WASM", async () => {
    const { adapter, emitConnection } = makeNativeHost();
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
      .mockRejectedValueOnce(new Error("native guest unavailable"));

    await adapter.initialize();
    expect(supportsAiDecisionDiagnostics(adapter)).toBe(false);
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    await flushPromises();

    expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(2);
    expect(supportsAiDecisionDiagnostics(adapter)).toBe(true);
    if (supportsAiDecisionDiagnostics(adapter)) {
      adapter.setAiDecisionDiagnosticsEnabled(true);
    }
    expect(mocks.setAiDecisionDiagnosticsEnabled).toHaveBeenCalledWith(true);
  });

  it("releases a native seat when its PeerJS guest closes during attachment", async () => {
    const { adapter, emitConnection } = makeNativeHost();
    const guestAttachment = deferred<typeof NATIVE_GUEST_ATTACHMENT>();
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
      .mockImplementationOnce(() => guestAttachment.promise);

    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    guest.simulateClose();
    guestAttachment.resolve(NATIVE_GUEST_ATTACHMENT);
    await flushPromises(20);

    const host = adapter as unknown as { guestSessions: Map<number, unknown> };
    expect(host.guestSessions.has(1)).toBe(false);
    expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenCalledWith({
      type: "SetKind",
      data: { seatIndex: 1, kind: { type: "WaitingHuman" } },
    });
    expect(nativeWebSocketMocks.dispose).toHaveBeenCalledOnce();

    nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Island"], sideboard: [] } },
    });
    await flushPromises(10);
    expect(host.guestSessions.has(1)).toBe(true);
    adapter.dispose();
  });

  it("exposes local diagnostics after native pregame seat release falls back to WASM", async () => {
    const { adapter, emitConnection } = makeNativeHost();
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
      .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
    nativeWebSocketMocks.sendSeatMutation.mockRejectedValue(new Error("native seat sync unavailable"));

    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    await flushPromises();
    expect(supportsAiDecisionDiagnostics(adapter)).toBe(false);
    guest.simulateClose();
    await vi.waitFor(() => expect(supportsAiDecisionDiagnostics(adapter)).toBe(true));

    expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenCalledOnce();
    expect(supportsAiDecisionDiagnostics(adapter)).toBe(true);
    if (supportsAiDecisionDiagnostics(adapter)) {
      adapter.setAiDecisionDiagnosticsEnabled(true);
    }
    expect(mocks.setAiDecisionDiagnosticsEnabled).toHaveBeenCalledWith(true);
  });

  it("sounds a native host's own answered spell once, through the sidecar's correlated reply", async () => {
    const [{ useGameStore }, { usePreferencesStore }, { processRemoteUpdate, abandonPendingDispatches, dispatchAction }, { audioManager }] = await Promise.all([
      import("../../stores/gameStore"), import("../../stores/preferencesStore"),
      import("../../game/dispatch"), import("../../audio/AudioManager"),
    ]);
    nativeWebSocketMocks.real = true;
    const { adapter, emitConnection } = makeNativeHost(2);
    const fullKey = { game_code: "SOUND", generation: 1 };
    const attach = async (pid: number) => {
      await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(pid + 1));
      const socket = AuditSocket.sockets[pid];
      await flushPromises(20);
      socket.frame("ServerHello", { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full", command_correlation: "CommandIdV1" });
      await vi.waitFor(() => expect(socket.sent.length).toBeGreaterThan(0));
      socket.frame("SessionAttached", { game_code: "SOUND", player_id: pid, player_token: `sound-native-${pid}`, full_key: fullKey });
      for (const s of AuditSocket.sockets) s.frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
    };
    const playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    // Whole boards, as the sidecar sends: the presenter reads more of them than `remoteState` fills in.
    const before = buildGameState({ turn_number: 1 });
    const after = buildGameState({ turn_number: 2 });
    try {
      const init = adapter.initialize();
      await attach(0);
      await init;
      const joining = joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Plains"], sideboard: [] } } });
      await attach(1);
      await joining;
      const start = adapter.initializeGame();
      await vi.waitFor(() => expect(AuditSocket.sockets[0].sent.some((m) => m.type === "SeatMutate")).toBe(true));
      for (const [pid, s] of AuditSocket.sockets.entries()) {
        s.frame("GameStarted", { state_revision: 1, state: before, your_player: pid, full_key: fullKey });
      }
      AuditSocket.sockets[0].frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
      await start;
      await flushPromises(30);

      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      const published: string[][] = [];
      adapter.onEvent((event) => {
        if (event.type !== "stateChanged") return;
        published.push(event.events.map(({ type }) => type));
        void processRemoteUpdate(event.snapshot, event.events, event.logEntries);
      });
      useGameStore.setState({ gameMode: "p2p-host", gameState: before, adapter });
      const hostSocket = AuditSocket.sockets[0];
      const answered = dispatchAction({ type: "PassPriority" }, 0);
      await vi.waitFor(() => expect(hostSocket.sent.some((m) => m.type === "Action")).toBe(true));
      const commandId = hostSocket.sent.find((m) => m.type === "Action")!.command_id;
      expect(commandId).toBeDefined();
      const update = {
        state_revision: 2, state: after, log_entries: [], full_key: fullKey,
        events: [{ type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } }],
      };
      AuditSocket.sockets[1].frame("StateUpdate", update);
      hostSocket.frame("StateUpdate", update, commandId);
      await answered;
      // The bridge hands the revision to the host once every seat has it.
      await vi.waitFor(() => expect(published).toEqual([["SpellCast"]]));
      await vi.waitFor(() => expect(playSfx).toHaveBeenCalled());
      // This suite fakes timers: run them on, so a second sound would be heard.
      await vi.advanceTimersByTimeAsync(50);

      expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["SpellCast"]);
    } finally {
      playSfx.mockRestore();
      abandonPendingDispatches();
      useGameStore.getState().reset();
      adapter.dispose();
    }
  });

  it("keeps an in-flight Concede pending slot through reconnect and duplicate requests", async () => {
    nativeWebSocketMocks.real = true;
    const { adapter, emitConnection } = makeNativeHost(3, { gameId: "audit18", roomCode: "ABCDE" });
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    const fullKey = { game_code: "AUDIT", generation: 1 };
    const attach = async (pid: number) => {
      await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(pid + 1));
      const socket = AuditSocket.sockets[pid];
      await flushPromises(20);
      socket.frame("ServerHello", { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full" });
      await vi.waitFor(() => expect(socket.sent.length).toBeGreaterThan(0));
      socket.frame("SessionAttached", { game_code: "AUDIT", player_id: pid, player_token: `audit-native-${pid}`, full_key: fullKey });
      for (const s of AuditSocket.sockets) s.frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
    };
    try {
      const init = adapter.initialize();
      await attach(0);
      await init;
      const joining = joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Plains"], sideboard: [] } } });
      await attach(1);
      const guest = await joining;
      await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(2));
      const joining2 = joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Island"], sideboard: [] } } });
      await attach(2);
      const remaining = await joining2;
      const start = adapter.initializeGame();
      await vi.waitFor(() => expect(AuditSocket.sockets[0].sent.some((m) => m.type === "SeatMutate")).toBe(true));
      for (const [pid, s] of AuditSocket.sockets.entries()) {
        s.frame("GameStarted", { state_revision: 1, state: remoteState("before Concede"), your_player: pid, full_key: fullKey });
      }
      AuditSocket.sockets[0].frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
      await start;
      await flushPromises(30);
      const setup = (await guest.getSentMessages()).find((m) => (m as P2PMessage).type === "game_setup") as Extract<P2PMessage, { type: "game_setup" }>;
      const socket = AuditSocket.sockets[1];
      const submission = { interactionId: "interaction-1", response: { type: "choose", data: { choiceId: "a" } } } as never;
      const firstConcede = adapter.concedeDisconnected(1);
      await vi.waitFor(() => expect(socket.sent.filter((m) => m.type === "Action")).toHaveLength(1));
      const guardedAction = guest.simulateData({ type: "action", senderPlayerId: 1, action: { type: "PassPriority" } });
      await flushPromises(30);
      expect(socket.sent.filter((m) => m.type === "Action")).toHaveLength(1);
      await guardedAction;
      await guest.simulateData({ type: "interaction", senderPlayerId: 1, submission });
      await guest.simulateData({ type: "concede" });
      await expect(adapter.submitAction({ type: "PassPriority" }, 1)).rejects.toThrow("departure is in progress");
      await expect(adapter.submitInteraction(submission, 1)).rejects.toThrow("departure is in progress");
      expect(socket.sent.filter((m) => m.type === "Action" || m.type === "Interaction")).toHaveLength(1);
      guest.simulateClose();
      socket.frame("ActionRejected", { rejection: { code: "invalid_action", disposition: "invalid", message: "Concede rejected", related_object_ids: [] }, full_key: fullKey });
      await firstConcede;
      // The concession did not commit and the seat is still away, so its loopback is
      // released again: the engine authority must keep seeing the seat as gone.
      expect(socket.readyState).toBe(3);
      expect(events).not.toContainEqual(expect.objectContaining({ type: "playerConceded", playerId: 1 }));
      const rejectedSaves = persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<[string, { eliminatedSeats: number[] }]>;
      expect(rejectedSaves[rejectedSaves.length - 1]?.[1].eliminatedSeats).not.toContain(1);
      expect((await remaining.getSentMessages()).filter((m) => (m as P2PMessage).type === "player_conceded")).toHaveLength(0);
      // A returning seat reattaches its loopback on its own token first; the view the
      // engine sends it on return is the handoff the guest's reconnect is acknowledged with.
      const reattachSeat = async (index: number, revision: number, label: string) => {
        await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(index + 1));
        const reattached = AuditSocket.sockets[index];
        await flushPromises(20);
        reattached.frame("ServerHello", { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full" });
        await vi.waitFor(() => expect(reattached.sent.length).toBeGreaterThan(0));
        reattached.frame("GameStarted", { state_revision: revision, state: remoteState(label), your_player: 1, player_token: "audit-native-1", full_key: fullKey });
        return reattached;
      };
      const live = () => AuditSocket.sockets.filter((s) => s.readyState === 1);
      const retrying = joinGuest(emitConnection, { type: "reconnect", playerToken: setup.playerToken! });
      const returned = await reattachSeat(3, 2, "returning seat view");
      const retry = await retrying;
      await flushPromises(40);
      expect(await retry.getSentMessages()).toContainEqual(expect.objectContaining({ type: "reconnect_ack" }));
      const nextAction = retry.simulateData({ type: "action", senderPlayerId: 1, action: { type: "PassPriority" } });
      await vi.waitFor(() => expect(returned.sent.filter((m) => m.type === "Action")).toHaveLength(1));
      for (const s of live()) s.frame("StateUpdate", { state_revision: 3, state: remoteState("post-rejection operation"), events: [], full_key: fullKey });
      await nextAction;
      retry.simulateClose();
      expect(events).toContainEqual(expect.objectContaining({ type: "opponentDisconnectedWithChoice", playerId: 1 }));
      expect(returned.readyState).toBe(3);
      let concessionDone = false;
      void adapter.concedeDisconnected(1).then(() => { concessionDone = true; });
      const conceding = await reattachSeat(4, 3, "seat reattached to concede");
      await vi.waitFor(() => expect(conceding.sent.filter((m) => m.type === "Action")).toHaveLength(1));
      const reconnect = await joinGuest(emitConnection, { type: "reconnect", playerToken: setup.playerToken! });
      await flushPromises(40);
      const frames = await reconnect.getSentMessages();
      expect(frames).not.toContainEqual(expect.objectContaining({ type: "reconnect_ack" }));
      expect(frames).not.toContainEqual(expect.objectContaining({ type: "reconnect_rejected" }));
      await reconnect.simulateData({ type: "action", senderPlayerId: 1, action: { type: "PassPriority" } });
      await adapter.concedeDisconnected(1);
      await adapter.kickPlayer(1);
      expect(conceding.sent.filter((m) => m.type === "Action")).toHaveLength(1);
      // The Native reply must settle the original Concede, never a
      // replacement pending resolver from the reconnecting PeerSession.
      for (const s of live()) s.frame("StateUpdate", { state_revision: 4, state: remoteState("Concede response"), events: [], full_key: fullKey });
      await flushPromises(60);
      expect(concessionDone).toBe(true);
      const host = adapter as unknown as { eliminatedSeats: Set<number>; gameRunState: string };
      expect(host.eliminatedSeats.has(1)).toBe(true);
      const saves = persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<[string, { eliminatedSeats: number[] }]>;
      expect(saves[saves.length - 1]?.[1].eliminatedSeats).toContain(1);
      expect((await remaining.getSentMessages()).filter((m) => (m as P2PMessage).type === "player_conceded")).toHaveLength(1);
      expect((await remaining.getSentMessages()).filter((m) => (m as P2PMessage).type === "player_kicked")).toHaveLength(0);
      expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
      expect(host.gameRunState).toBe("running");
    } finally { adapter.dispose(); }
  });

  it("restores a retired Full session's terminal for a returning seat when the first terminal commit was unavailable", async () => {
    nativeWebSocketMocks.real = true;
    const { adapter, emitConnection } = makeNativeHost(2, { gameId: "retired-redial", roomCode: "ABCDE" });
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    const fullKey = { game_code: "RETIRED", generation: 1 };
    const attach = async (pid: number) => {
      await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(pid + 1));
      const socket = AuditSocket.sockets[pid];
      await flushPromises(20);
      socket.frame("ServerHello", { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full" });
      await vi.waitFor(() => expect(socket.sent.length).toBeGreaterThan(0));
      socket.frame("SessionAttached", { game_code: "RETIRED", player_id: pid, player_token: `retired-native-${pid}`, full_key: fullKey });
      for (const s of AuditSocket.sockets) s.frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
    };
    try {
      const init = adapter.initialize();
      await attach(0);
      await init;
      const joining = joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Plains"], sideboard: [] } } });
      await attach(1);
      const guest = await joining;
      const start = adapter.initializeGame();
      await vi.waitFor(() => expect(AuditSocket.sockets[0].sent.some((m) => m.type === "SeatMutate")).toBe(true));
      for (const [pid, s] of AuditSocket.sockets.entries()) {
        s.frame("GameStarted", { state_revision: 1, state: remoteState("before the terminal"), your_player: pid, full_key: fullKey });
      }
      AuditSocket.sockets[0].frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
      await start;
      await flushPromises(30);
      const setup = (await guest.getSentMessages()).find((m) => (m as P2PMessage).type === "game_setup") as Extract<P2PMessage, { type: "game_setup" }>;

      // The guest drops while the game is live: its loopback seat is suspended.
      guest.simulateClose();
      await vi.waitFor(() => expect(AuditSocket.sockets[1].readyState).toBe(3));

      // The game ends while it is away, and the host's terminal commit is unavailable.
      const finalView = (pid: number) => ({
        ...remoteState(`retired terminal ${pid}`),
        waiting_for: { type: "GameOver", data: { winner: 0 } },
        eliminated_players: [1],
        filteredFor: pid,
      }) as unknown as GameState;
      const hostFinal = finalView(0);
      const guestFinal = finalView(1);
      const delivery = (deliveryId: string, view: GameState): FullTerminalDelivery => ({
        key: fullKey,
        terminalRevision: 2,
        deliveryId,
        credential: `${deliveryId}-credential`,
        display: { winner: 0, reason: "Full terminal reason" },
        finalView: view,
      });
      const deliveries = new Map<string, FullTerminalDelivery>([
        ["retired-native-0", delivery("host-delivery", hostFinal)],
        ["retired-native-1", delivery("guest-delivery", guestFinal)],
      ]);
      nativeTerminalMocks.bootstrap.mockImplementation(async (_url, _key, playerToken) =>
        deliveries.get(playerToken ?? "") ?? null);
      terminalMocks.commitP2PTerminalResult.mockResolvedValueOnce(false);
      AuditSocket.sockets[0].frame("StateUpdate", { state_revision: 2, state: hostFinal, events: [], full_key: fullKey });
      await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({ type: "terminalUnavailable" })));
      const host = adapter as unknown as { terminalResult: { revision: number } | null };
      expect(host.terminalResult).toBeNull();

      // The guest redials after the server retired the session: the server's real
      // refusal for its identity is an Error frame on the reattachment socket.
      const redial = joinGuest(emitConnection, { type: "reconnect", playerToken: setup.playerToken! });
      await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(3));
      const refused = AuditSocket.sockets[2];
      await flushPromises(20);
      refused.frame("ServerHello", { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full" });
      await vi.waitFor(() => expect(refused.sent.length).toBeGreaterThan(0));
      refused.frame("Error", { message: "Reconnect session identity is no longer current" });
      const returning = await redial;

      await vi.waitFor(async () => {
        expect(await returning.getSentMessages()).toContainEqual(expect.objectContaining({ type: "terminal_result" }));
      });
      const frames = await returning.getSentMessages() as P2PMessage[];
      const ack = frames.find((m): m is Extract<P2PMessage, { type: "reconnect_ack" }> => m.type === "reconnect_ack");
      const terminal = frames.find((m): m is Extract<P2PMessage, { type: "terminal_result" }> => m.type === "terminal_result");
      expect(ack?.state).toEqual(guestFinal);
      expect(ack?.revision).toBe(2);
      expect(terminal?.result.recipient).toBe(1);
      expect(terminal?.result.finalStateCommitment).toBe(await p2pFinalStateCommitment(guestFinal));
      expect(frames.findIndex((m) => m.type === "reconnect_ack"))
        .toBeLessThan(frames.findIndex((m) => m.type === "terminal_result"));
      expect(frames.some((m) => m.type === "reconnect_rejected")).toBe(false);
      expect(host.terminalResult?.revision).toBe(2);
      expect(terminalMocks.commitP2PTerminalResult).toHaveBeenCalledTimes(2);
    } finally { adapter.dispose(); }
  });

  it("shares one in-flight terminal commit between concurrent callers", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    const gate = deferred<boolean>();
    terminalMocks.commitP2PTerminalResult.mockReturnValueOnce(gate.promise);
    const host = adapter as unknown as {
      commitTerminalIfComplete: (snapshot: EngineSnapshot, revision: number) => Promise<boolean>;
      terminalResult: { revision: number } | null;
    };
    const snapshot: EngineSnapshot = {
      state: { ...remoteState("terminal"), waiting_for: { type: "GameOver", data: { winner: 0 } } } as unknown as GameState,
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 1,
    };
    const first = host.commitTerminalIfComplete(snapshot, 3);
    const second = host.commitTerminalIfComplete(snapshot, 3);
    await vi.waitFor(() => expect(terminalMocks.commitP2PTerminalResult).toHaveBeenCalledTimes(1));
    await flushPromises(20);
    expect(terminalMocks.commitP2PTerminalResult).toHaveBeenCalledTimes(1);
    gate.resolve(true);
    await expect(Promise.all([first, second])).resolves.toEqual([true, true]);
    expect(terminalMocks.commitP2PTerminalResult).toHaveBeenCalledTimes(1);
    expect(host.terminalResult?.revision).toBe(3);
    adapter.dispose();
  });

  it("keeps a disconnected native seat reconnectable when Concede rejects before send", async () => {
    const { adapter, emitConnection } = makeNativeHost(3, {
      gameId: "native-concede-regression",
      roomCode: "ABCDE",
    });
    const hostEvents: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => hostEvents.push(event));
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
      .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT)
      .mockResolvedValueOnce({ ...NATIVE_GUEST_ATTACHMENT, playerId: 2, playerToken: "native-guest-2" });

    await adapter.initialize();
    const disconnected = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    const remaining = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Island"], sideboard: [] } },
    });

    const start = adapter.initializeGame();
    await vi.waitFor(() => expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenCalledWith({ type: "Start" }));
    const nativeSnapshot: EngineSnapshot = {
      state: remoteState("native P2P game started"),
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 1,
    };
    const nativeListeners = nativeWebSocketMocks.onEvent.mock.calls.map(
      ([listener]) => listener as (event: WsAdapterEvent) => void,
    );
    expect(nativeListeners).toHaveLength(3);
    for (const onNativeEvent of nativeListeners) {
      onNativeEvent({ type: "stateChanged", snapshot: nativeSnapshot, events: [], serverRevision: 1 });
    }
    await start;
    await flushPromises(20);

    const setup = (await disconnected.getSentMessages()).find(
      (message) =>
        typeof message === "object" &&
        message !== null &&
        (message as { type?: string }).type === "game_setup",
    ) as { playerToken?: string } | undefined;
    expect(setup?.playerToken).toBeDefined();

    disconnected.simulateClose();
    await vi.waitFor(() => expect(hostEvents).toContainEqual(expect.objectContaining({
      type: "opponentDisconnectedWithChoice",
      playerId: 1,
    })));

    // The seat's loopback was released when its PeerJS channel dropped, so the engine
    // authority sees the seat away; its token and view are kept for the return.
    expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false);
    // Conceding for it reattaches the loopback; the send itself is then rejected before
    // reaching the wire (as WebSocketAdapter does for a socket that is not OPEN).
    nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
    nativeWebSocketMocks.submitAction.mockImplementationOnce(async (playerId, _action, _actor) => {
      nativeWebSocketMocks.preSendRejections.push(playerId ?? -1);
      throw new AdapterError(AdapterErrorCode.ACTION_NOT_SENT, "WebSocket not connected", false);
    });
    remaining.sent.length = 0;
    await adapter.concedeDisconnected(1);

    expect(nativeWebSocketMocks.submitAction).toHaveBeenCalledWith(
      1,
      expect.objectContaining({ type: "Concede", data: { player_id: 1 } }),
      1,
    );
    expect(nativeWebSocketMocks.preSendRejections).toEqual([1]);
    expect(nativeWebSocketMocks.sentActions).toEqual([]);
    // A concession that did not commit leaves the seat away, so it is released again.
    expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false);

    const savedCalls = persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<
      [string, { playerTokens: Record<number, string>; eliminatedSeats: number[] }]
    >;
    const saved = savedCalls[savedCalls.length - 1]?.[1];
    expect.soft(saved?.playerTokens[1]).toBe(setup?.playerToken);
    expect.soft(saved?.eliminatedSeats).not.toContain(1);

    // The returning guest reattaches its seat to the engine authority; the view the
    // authority sends the seat on its return is the handoff.
    nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
    const attachCalls = nativeWebSocketMocks.initializePregame.mock.calls.length;
    const reconnecting = joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup?.playerToken ?? "missing-player-token",
    });
    await vi.waitFor(() =>
      expect(nativeWebSocketMocks.initializePregame.mock.calls.length).toBe(attachCalls + 1),
    );
    await flushPromises(5);
    const listeners = nativeWebSocketMocks.onEvent.mock.calls;
    (listeners[listeners.length - 1][0] as (event: WsAdapterEvent) => void)({
      type: "stateChanged",
      snapshot: { ...nativeSnapshot, state: remoteState("native revision two") },
      events: [],
      serverRevision: 2,
    });
    const reconnect = await reconnecting;
    await flushPromises(20);
    expect(nativeWebSocketMocks.openSockets.has(1)).toBe(true);
    const reconnectMessages = await reconnect.getSentMessages();
    expect.soft(reconnectMessages).toContainEqual(expect.objectContaining({
      type: "reconnect_ack",
      assignedPlayerId: 1,
    }));
    expect.soft(reconnectMessages).not.toContainEqual(expect.objectContaining({ type: "reconnect_rejected" }));
    expect.soft(await remaining.getSentMessages()).not.toContainEqual(expect.objectContaining({
      type: "player_conceded",
      playerId: 1,
    }));
    adapter.dispose();
  });

  it("treats a structured Engine rejection as a definite Concede non-commit", async () => {
    const { adapter } = makeHost(2);
    const hostEvents: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => hostEvents.push(event));
    await adapter.initialize();
    markStarted(adapter);
    const rejection = {
      code: "invalid_action" as const,
      disposition: "invalid" as const,
      message: "Concede was rejected",
      related_object_ids: [],
    };
    mockSubmitAction.mockRejectedValueOnce(new AdapterError(
      AdapterErrorCode.ACTION_REJECTED,
      rejection.message,
      true,
      undefined,
      rejection,
    ));

    const outcome = await (adapter as unknown as {
      concedePlayer: (
        pid: number,
        reason: string,
        origin: "conceded",
      ) => Promise<string>;
    }).concedePlayer(1, "Player conceded", "conceded");

    expect(outcome).toBe("definite_non_commit");
    expect((adapter as unknown as { eliminatedSeats: Set<number> }).eliminatedSeats.has(1)).toBe(false);
    expect(hostEvents).not.toContainEqual(expect.objectContaining({ type: "playerConceded", playerId: 1 }));
    adapter.dispose();
  });

  it("reconciles an unknown WASM Concede once and publishes a proven elimination once", async () => {
    const { adapter } = makeHost(2);
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    markStarted(adapter);
    events.length = 0;
    const committed = {
      ...remoteState("WASM Concede committed"),
      eliminated_players: [1],
    } as GameState;
    mockGetState.mockResolvedValue(committed);
    mockSubmitAction.mockRejectedValueOnce(new Error("response lost after commit"));
    const concede = (adapter as unknown as {
      concedePlayer: (pid: number, reason: string, origin: "conceded") => Promise<string>;
    }).concedePlayer.bind(adapter);

    await expect(concede(1, "Player conceded", "conceded")).resolves.toBe("committed");
    expect((adapter as unknown as { eliminatedSeats: Set<number> }).eliminatedSeats.has(1)).toBe(true);
    expect(mockSubmitAction).toHaveBeenCalledOnce();
    expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
    expect(events.filter((event) => event.type === "stateChanged")).toHaveLength(1);

    await expect(concede(1, "Player conceded", "conceded")).resolves.toBe("inactive");
    expect(mockSubmitAction).toHaveBeenCalledOnce();
    expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
    adapter.dispose();
  });

  it("does not replay an unknown WASM Concede until a later explicit request", async () => {
    const { adapter } = makeHost(2);
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    markStarted(adapter);
    events.length = 0;
    mockGetState.mockResolvedValue(remoteState("WASM Concede did not commit"));
    mockSubmitAction.mockRejectedValueOnce(new Error("response lost after send"));
    const concede = (adapter as unknown as {
      concedePlayer: (pid: number, reason: string, origin: "conceded") => Promise<string>;
    }).concedePlayer.bind(adapter);

    await expect(concede(1, "Player conceded", "conceded")).resolves.toBe("definite_non_commit");
    expect(mockSubmitAction).toHaveBeenCalledOnce();
    expect((adapter as unknown as { eliminatedSeats: Set<number> }).eliminatedSeats.has(1)).toBe(false);
    expect(events).not.toContainEqual(expect.objectContaining({ type: "playerConceded", playerId: 1 }));

    mockSubmitAction.mockResolvedValueOnce({ events: [] });
    await expect(concede(1, "Player conceded", "conceded")).resolves.toBe("committed");
    expect(mockSubmitAction).toHaveBeenCalledTimes(2);
    adapter.dispose();
  });

  it("keeps unknown WASM Concede fenced when snapshot fails, then reconciles before retry", async () => {
    const { adapter } = makeHost(2);
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    markStarted(adapter);
    events.length = 0;
    mockSubmitAction.mockRejectedValueOnce(new Error("response lost after send"));
    mockGetState.mockRejectedValueOnce(new Error("snapshot unavailable"));
    const host = adapter as unknown as {
      concedePlayer: (pid: number, reason: string, origin: "conceded") => Promise<string>;
      uncertainConcedeSeats: Set<number>;
      eliminatedSeats: Set<number>;
    };
    const concede = host.concedePlayer.bind(adapter);

    await expect(concede(1, "Player conceded", "conceded")).resolves.toBe("unknown");
    expect(host.uncertainConcedeSeats.has(1)).toBe(true);
    expect(mockSubmitAction).toHaveBeenCalledOnce();
    expect(events).not.toContainEqual(expect.objectContaining({ type: "playerConceded", playerId: 1 }));

    mockGetState.mockResolvedValue({
      ...remoteState("WASM Concede committed before retry"),
      eliminated_players: [1],
    } as GameState);
    await expect(concede(1, "Player conceded", "conceded")).resolves.toBe("committed");
    expect(mockSubmitAction).toHaveBeenCalledOnce();
    expect(host.eliminatedSeats.has(1)).toBe(true);
    expect(host.uncertainConcedeSeats.has(1)).toBe(false);
    expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
    adapter.dispose();
  });

  describe("overlapping departure requests after an unknown WASM Concede", () => {
    async function hostWithUncertainConcede() {
      const { adapter } = makeHost(2);
      const events: P2PAdapterEvent[] = [];
      adapter.onEvent((event) => events.push(event));
      await adapter.initialize();
      markStarted(adapter);
      events.length = 0;
      mockSubmitAction.mockRejectedValueOnce(new Error("response lost after send"));
      mockGetState.mockRejectedValueOnce(new Error("snapshot unavailable"));
      const host = adapter as unknown as {
        uncertainConcedeSeats: Set<number>;
        concedingSeats: Set<number>;
        eliminatedSeats: Set<number>;
      };
      await adapter.concedeDisconnected(1);
      expect(host.uncertainConcedeSeats.has(1)).toBe(true);
      expect(mockSubmitAction).toHaveBeenCalledOnce();
      return { adapter, events, host };
    }

    it("retires once when both reconciliations would prove the Concede committed", async () => {
      const { adapter, events, host } = await hostWithUncertainConcede();
      const committed = { ...remoteState("WASM Concede committed"), eliminated_players: [1] } as GameState;
      const snapshot = deferred<GameState>();
      mockGetState.mockResolvedValue(committed);
      mockGetState.mockResolvedValueOnce(snapshot.promise);

      const first = adapter.concedeDisconnected(1);
      const second = adapter.concedeDisconnected(1);
      await flushPromises();
      expect(host.uncertainConcedeSeats.has(1)).toBe(false);
      snapshot.resolve(committed);
      await Promise.all([first, second]);

      expect(mockSubmitAction).toHaveBeenCalledOnce();
      expect(host.eliminatedSeats.has(1)).toBe(true);
      expect(host.concedingSeats.has(1)).toBe(false);
      expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
      adapter.dispose();
    });

    it("submits one new Concede when both reconciliations would prove non-commit", async () => {
      const { adapter, events, host } = await hostWithUncertainConcede();
      const live = remoteState("WASM Concede did not commit");
      const snapshot = deferred<GameState>();
      mockGetState.mockResolvedValue(live);
      mockGetState.mockResolvedValueOnce(snapshot.promise);

      const first = adapter.concedeDisconnected(1);
      const second = adapter.concedeDisconnected(1);
      await flushPromises();
      snapshot.resolve(live);
      await Promise.all([first, second]);

      expect(mockSubmitAction).toHaveBeenCalledTimes(2);
      expect(host.eliminatedSeats.has(1)).toBe(true);
      expect(host.uncertainConcedeSeats.has(1)).toBe(false);
      expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
      adapter.dispose();
    });
  });

  it("waits for recipient terminal authority before consuming a reconnect GameOver snapshot", async () => {
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce({ playerId: 0, playerToken: "host-full-token", gameCode: "native-game", fullKey: { game_code: "native-game", generation: 6 } })
      .mockResolvedValueOnce({ playerId: 1, playerToken: "guest-full-token", gameCode: "native-game", fullKey: { game_code: "native-game", generation: 6 } });
    const { adapter } = makeNativeHost(2);
    await adapter.initialize();
    const finalState = {
      ...remoteState("Full reconnect terminal state"),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as GameState;
    const fullKey = { game_code: "native-game", generation: 6 };
    const terminal = (deliveryId: string, credential: string): FullTerminalDelivery => ({
      key: fullKey,
      terminalRevision: 19,
      deliveryId,
      credential,
      display: { winner: 0, reason: "Full terminal" },
      finalView: finalState,
    });
    const hostDelivery = deferred<FullTerminalDelivery | null>();
    const guestDelivery = deferred<FullTerminalDelivery | null>();
    nativeTerminalMocks.bootstrap.mockImplementation(async (_url, _key, token) =>
      token === "host-full-token" ? hostDelivery.promise : guestDelivery.promise,
    );
    type BridgeHarness = {
      fullKey: typeof fullKey;
      playerTokens: Map<number, string>;
      latestViews: Map<number, { snapshot: EngineSnapshot; events: GameEvent[]; revision: number }>;
      terminalResume: () => Promise<unknown>;
    };
    const bridge = (adapter as unknown as { nativeBridge: BridgeHarness }).nativeBridge;
    bridge.fullKey = fullKey;
    bridge.playerTokens.set(0, "host-full-token");
    bridge.playerTokens.set(1, "guest-full-token");
    bridge.latestViews.set(0, {
      snapshot: {
        state: finalState,
        legalResult: { actions: [], autoPassRecommended: false },
        seq: 1,
      },
      events: [],
      revision: 19,
    });

    let settled = false;
    const pending = bridge.terminalResume().then((result) => {
      settled = true;
      return result;
    });
    await flushPromises();
    expect(nativeTerminalMocks.bootstrap).toHaveBeenCalledTimes(2);
    expect(settled).toBe(false);

    hostDelivery.resolve(terminal("host-delivery", "host-credential"));
    guestDelivery.resolve(terminal("guest-delivery", "guest-credential"));
    await expect(pending).resolves.toMatchObject({ revision: 19, display: { winner: 0 } });
    expect(settled).toBe(true);
    adapter.dispose();
  });

  it("retires exactly once when the fresh Full seat proves an unknown Concede committed", async () => {
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_HOST_ATTACHMENT);
    const { adapter } = makeNativeHost(3, { gameId: "unknown-concede-committed", roomCode: "ABCDE" });
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    markStarted(adapter);

    const committedState = { ...remoteState("Concede committed"), eliminated_players: [1] } as GameState;
    const snapshot: EngineSnapshot = {
      state: committedState,
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 2,
    };
    type BridgeHarness = {
      playerTokens: Map<number, string>;
      latestViews: Map<number, { snapshot: EngineSnapshot; events: GameEvent[]; revision: number }>;
      submitAction: (action: GameAction, playerId: number) => Promise<{ events: GameEvent[] }>;
      reconnectClient: (playerId: number, token: string) => Promise<unknown>;
      getSnapshot: () => Promise<EngineSnapshot>;
    };
    const host = adapter as unknown as {
      nativeBridge: BridgeHarness;
      guestSessions: Map<number, { send: (message: P2PMessage) => Promise<boolean>; close: () => void }>;
      eliminatedSeats: Set<number>;
      concedingSeats: Set<number>;
      playerTokens: Map<number, string>;
    };
    const bridge = host.nativeBridge;
    bridge.playerTokens.set(1, "native-seat-1");
    host.playerTokens.set(1, "p2p-seat-1");
    bridge.latestViews.set(0, { snapshot, events: [], revision: 8 });
    bridge.submitAction = vi.fn(async () => { throw new Error("response lost after send"); });
    bridge.reconnectClient = vi.fn(async (playerId, token) => {
      expect(playerId).toBe(1);
      expect(token).toBe("native-seat-1");
      bridge.latestViews.set(playerId, { snapshot, events: [], revision: 8 });
      return { playerId, playerToken: token };
    });
    bridge.getSnapshot = vi.fn(async () => snapshot);
    const departureFrames: P2PMessage[] = [];
    host.guestSessions.set(2, {
      send: vi.fn(async (message) => { departureFrames.push(message); return true; }),
      close: vi.fn(),
    });
    persistenceMocks.saveP2PHostSession.mockClear();

    await adapter.concedeDisconnected(1);
    expect(bridge.submitAction).toHaveBeenCalledOnce();
    expect(bridge.reconnectClient).toHaveBeenCalledOnce();
    expect(host.eliminatedSeats.has(1)).toBe(true);
    expect(host.concedingSeats.has(1)).toBe(false);
    expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
    expect(persistenceMocks.saveP2PHostSession).toHaveBeenCalledOnce();
    expect(departureFrames.filter((message) => message.type === "player_conceded")).toHaveLength(1);

    await adapter.concedeDisconnected(1);
    expect(bridge.submitAction).toHaveBeenCalledOnce();
    expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
    expect(persistenceMocks.saveP2PHostSession).toHaveBeenCalledOnce();
    expect(departureFrames.filter((message) => message.type === "player_conceded")).toHaveLength(1);
    adapter.dispose();
  });

  it("restores a native seat after reconnect proves an unknown Concede did not commit", async () => {
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_HOST_ATTACHMENT);
    const { adapter } = makeNativeHost(3);
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    markStarted(adapter);

    const liveState = remoteState("Concede did not commit");
    const snapshot: EngineSnapshot = {
      state: liveState,
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 2,
    };
    type BridgeHarness = {
      playerTokens: Map<number, string>;
      latestViews: Map<number, { snapshot: EngineSnapshot; events: GameEvent[]; revision: number }>;
      submitAction: (action: GameAction, playerId: number) => Promise<{ events: GameEvent[] }>;
      reconnectClient: (playerId: number, token: string) => Promise<unknown>;
      getSnapshot: () => Promise<EngineSnapshot>;
    };
    const host = adapter as unknown as {
      nativeBridge: BridgeHarness;
      guestSessions: Map<number, { send: (message: P2PMessage) => Promise<boolean>; close: () => void }>;
      eliminatedSeats: Set<number>;
      concedingSeats: Set<number>;
      playerTokens: Map<number, string>;
    };
    const bridge = host.nativeBridge;
    bridge.playerTokens.set(1, "native-seat-1");
    host.playerTokens.set(1, "p2p-seat-1");
    bridge.submitAction = vi.fn(async () => { throw new Error("response lost after send"); });
    bridge.reconnectClient = vi.fn(async (playerId, token) => {
      expect(playerId).toBe(1);
      expect(token).toBe("native-seat-1");
      bridge.latestViews.set(playerId, { snapshot, events: [], revision: 9 });
      return { playerId, playerToken: token };
    });
    bridge.getSnapshot = vi.fn(async () => snapshot);
    const departureFrames: P2PMessage[] = [];
    host.guestSessions.set(2, {
      send: vi.fn(async (message) => { departureFrames.push(message); return true; }),
      close: vi.fn(),
    });

    await adapter.concedeDisconnected(1);
    expect(bridge.submitAction).toHaveBeenCalledOnce();
    expect(bridge.reconnectClient).toHaveBeenCalledOnce();
    expect(host.eliminatedSeats.has(1)).toBe(false);
    expect(host.concedingSeats.has(1)).toBe(false);
    expect(host.playerTokens.has(1)).toBe(true);
    expect(events).not.toContainEqual(expect.objectContaining({ type: "playerConceded", playerId: 1 }));
    expect(departureFrames.filter((message) => message.type === "player_conceded")).toHaveLength(0);
    adapter.dispose();
  });

  it("reconciles an unresolved Concede before a later explicit departure retry", async () => {
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_HOST_ATTACHMENT);
    const { adapter } = makeNativeHost(3, { gameId: "unknown-concede-retry", roomCode: "ABCDE" });
    await adapter.initialize();
    markStarted(adapter);

    const snapshot: EngineSnapshot = {
      state: remoteState("prior Concede definitely did not commit"),
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 4,
    };
    type BridgeHarness = {
      playerTokens: Map<number, string>;
      latestViews: Map<number, { snapshot: EngineSnapshot; events: GameEvent[]; revision: number }>;
      submitAction: (action: GameAction, playerId: number) => Promise<{ events: GameEvent[] }>;
      reconnectClient: (playerId: number, token: string) => Promise<unknown>;
    };
    const host = adapter as unknown as {
      nativeBridge: BridgeHarness;
      guestSessions: Map<number, { send: (message: P2PMessage) => Promise<boolean>; close: () => void }>;
      eliminatedSeats: Set<number>;
      concedingSeats: Set<number>;
      uncertainConcedeSeats: Set<number>;
    };
    const bridge = host.nativeBridge;
    bridge.playerTokens.set(1, "native-seat-1");
    const order: string[] = [];
    let submissions = 0;
    let reconnects = 0;
    bridge.submitAction = vi.fn(async () => {
      submissions += 1;
      order.push("Concede");
      if (submissions === 1) throw new Error("response lost after send");
      return { events: [] };
    });
    bridge.reconnectClient = vi.fn(async (playerId, token) => {
      expect(playerId).toBe(1);
      expect(token).toBe("native-seat-1");
      reconnects += 1;
      order.push("Full reconnect barrier");
      if (reconnects === 1) throw new Error("temporary authority outage");
      bridge.latestViews.set(playerId, { snapshot, events: [], revision: 10 });
      return { playerId, playerToken: token };
    });
    const departureFrames: P2PMessage[] = [];
    host.guestSessions.set(2, {
      send: vi.fn(async (message) => { departureFrames.push(message); return true; }),
      close: vi.fn(),
    });

    await adapter.concedeDisconnected(1);
    expect(host.concedingSeats.has(1)).toBe(true);
    expect(host.uncertainConcedeSeats.has(1)).toBe(true);
    expect(submissions).toBe(1);
    expect(departureFrames.filter((message) => message.type === "player_conceded")).toHaveLength(0);

    await adapter.concedeDisconnected(1);
    expect(order).toEqual(["Concede", "Full reconnect barrier", "Full reconnect barrier", "Concede"]);
    expect(submissions).toBe(2);
    expect(host.uncertainConcedeSeats.has(1)).toBe(false);
    expect(host.concedingSeats.has(1)).toBe(false);
    expect(host.eliminatedSeats.has(1)).toBe(true);
    expect(departureFrames.filter((message) => message.type === "player_conceded")).toHaveLength(1);
    adapter.dispose();
  });

  it("corrects stale native resume elimination in both directions without changing kick denial", async () => {
    const liveState = { ...remoteState("live native resume"), eliminated_players: [] } as GameState;
    const staleEliminated = makeNativeResumeHost({ eliminatedSeats: [1], kickedTokens: ["native-guest-token"], state: liveState });
    await staleEliminated.adapter.initialize();
    const first = staleEliminated.adapter as unknown as {
      eliminatedSeats: Set<number>;
      disconnectedSeats: Map<number, unknown>;
      kickedTokens: Set<string>;
    };
    expect(first.eliminatedSeats.has(1)).toBe(false);
    expect(first.disconnectedSeats.has(1)).toBe(true);
    expect(first.kickedTokens.has("native-guest-token")).toBe(true);
    // The restored seat is away, so the run state pauses and submissions are refused.
    // The persisted membership had no away seat when the run state was first chosen.
    expect((staleEliminated.adapter as unknown as { gameRunState: string }).gameRunState)
      .toBe("paused-disconnect");
    await expect(staleEliminated.adapter.submitAction({ type: "PassPriority" } as GameAction, 0))
      .rejects.toMatchObject({ code: "P2P_PAUSED" });
    expect(nativeWebSocketMocks.sentActions).toHaveLength(0);
    const deniedReconnect = await joinGuest(staleEliminated.emitConnection, {
      type: "reconnect",
      playerToken: "native-guest-token",
    });
    expect(await deniedReconnect.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "reconnect_rejected",
      reason: "Player kicked",
    }));
    staleEliminated.adapter.dispose();

    const engineEliminated = { ...remoteState("eliminated native resume"), eliminated_players: [1] } as GameState;
    const staleLive = makeNativeResumeHost({ eliminatedSeats: [], state: engineEliminated });
    await staleLive.adapter.initialize();
    const second = staleLive.adapter as unknown as {
      eliminatedSeats: Set<number>;
      disconnectedSeats: Map<number, unknown>;
    };
    expect(second.eliminatedSeats.has(1)).toBe(true);
    expect(second.disconnectedSeats.has(1)).toBe(false);
    // The last stale away seat is gone, so the pause it caused is released and
    // submissions are admitted again.
    expect((staleLive.adapter as unknown as { gameRunState: string }).gameRunState).toBe("running");
    await staleLive.adapter.submitAction({ type: "PassPriority" } as GameAction, 0);
    expect(nativeWebSocketMocks.sentActions).toContainEqual(expect.objectContaining({
      playerId: 0,
      action: expect.objectContaining({ type: "PassPriority" }),
    }));
    staleLive.adapter.dispose();
  });

  it("resumes a durable terminal P2P result only from matching recipient-bound Full final views", async () => {
    const winnerState = (playerId: number): GameState => ({
      ...remoteState(`Full final view for ${playerId}`),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
      eliminated_players: [],
      filteredFor: playerId,
    } as unknown as GameState);
    const hostFinal = winnerState(0);
    const guestFinal = winnerState(1);
    const deliveries = new Map<string, FullTerminalDelivery>([
      ["native-host-token", {
        key: { game_code: "native-game", generation: 1 },
        terminalRevision: 12,
        deliveryId: "host-delivery",
        credential: "host-credential",
        display: { winner: 0, reason: "Full terminal reason" },
        finalView: hostFinal,
      }],
      ["native-guest-token", {
        key: { game_code: "native-game", generation: 1 },
        terminalRevision: 12,
        deliveryId: "guest-delivery",
        credential: "guest-credential",
        display: { winner: 0, reason: "Full terminal reason" },
        finalView: guestFinal,
      }],
    ]);
    nativeWebSocketMocks.initializePregame.mockRejectedValueOnce(new Error("Full session retired"));
    nativeTerminalMocks.bootstrap.mockImplementation(async (_url, _key, playerToken) =>
      deliveries.get(playerToken ?? "") ?? null);
    const retainedTerminal: P2PTerminalResult = {
      key: "native-resume-session",
      lease: { sessionKey: "native-resume-session", hostIncarnation: "prior-host-incarnation" },
      recipient: 0,
      revision: 12,
      terminalId: "durable-host-terminal",
      finalStateCommitment: await p2pFinalStateCommitment(hostFinal),
      display: { winner: 0, reason: "Full terminal reason" },
    };
    const { adapter, emitConnection } = makeNativeResumeHost({
      eliminatedSeats: [],
      state: hostFinal,
      terminalResult: retainedTerminal,
    });
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));

    await adapter.initialize();
    const host = adapter as unknown as {
      nativeBridge: {
        clients: Map<number, unknown>;
        terminalFinalViews: (revision: number) => Promise<Map<number, GameState>>;
        resumeGuest: (playerId: number) => Promise<unknown>;
      };
      terminalResult: { display: { winner: number | null; reason: string }; finalStateCommitment: string } | null;
      disconnectedSeats: Map<number, unknown>;
    };
    // The retired Full session has no engine authority left to reattach to.
    const resumeGuest = vi.spyOn(host.nativeBridge, "resumeGuest");
    const finalViews = await host.nativeBridge.terminalFinalViews(12);
    expect(nativeTerminalMocks.bootstrap).toHaveBeenCalledTimes(2);
    expect(finalViews.get(0)).toEqual(hostFinal);
    expect(finalViews.get(1)).toEqual(guestFinal);
    expect(await adapter.getState()).toEqual(hostFinal);
    expect(host.terminalResult).toEqual(retainedTerminal);
    expect(terminalMocks.commitP2PTerminalResult).not.toHaveBeenCalled();
    expect(events).toContainEqual({ type: "terminalResult", result: retainedTerminal });
    expect(host.disconnectedSeats.has(1)).toBe(true);
    expect(nativeTerminalMocks.acknowledge).not.toHaveBeenCalled();
    expect(persistenceMocks.clearGameStrict).not.toHaveBeenCalled();
    expect(mocks.resumeMultiplayerHostState).not.toHaveBeenCalled();
    expect(host.nativeBridge.clients.size).toBe(0);

    // A real P2PGuestAdapter terminates its transport as soon as it accepts
    // terminal_result, so it cannot ACK a later state_update.
    const reconnect = new FakeOpenableConnection();
    reconnect.refuseSendsAfter("terminal_result");
    emitConnection(reconnect as unknown as DataConnection);
    reconnect.fireOpen();
    await reconnect.simulateData({
      type: "reconnect",
      playerToken: "native-guest-token",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    });
    await vi.waitFor(async () => {
      expect(await reconnect.getSentMessages()).toContainEqual(expect.objectContaining({ type: "terminal_result" }));
    });
    const reconnectFrames = await reconnect.getSentMessages() as P2PMessage[];
    const reconnectAckIndex = reconnectFrames.findIndex((message) => message.type === "reconnect_ack");
    const terminalIndex = reconnectFrames.findIndex((message) => message.type === "terminal_result");
    const reconnectAck = reconnectFrames[reconnectAckIndex] as Extract<P2PMessage, { type: "reconnect_ack" }>;
    const terminal = reconnectFrames[terminalIndex] as Extract<P2PMessage, { type: "terminal_result" }>;
    expect(reconnectAck.state).toEqual(guestFinal);
    expect(resumeGuest).not.toHaveBeenCalled();
    expect(host.nativeBridge.clients.size).toBe(0);
    expect(terminal.result.finalStateCommitment).toBe(await p2pFinalStateCommitment(guestFinal));
    expect(terminal.result.lease).toEqual(reconnectAck.authority);
    expect(terminal.result.lease.hostIncarnation).not.toBe(retainedTerminal.lease.hostIncarnation);
    expect(terminal.result.terminalId).not.toBe(retainedTerminal.terminalId);
    expect(reconnectAckIndex).toBeGreaterThanOrEqual(0);
    expect(terminalIndex).toBeGreaterThan(reconnectAckIndex);
    expect(reconnect.acksSent).toContainEqual(expect.objectContaining({
      type: "state_ack",
      revision: reconnectAck.revision,
    }));
    expect(reconnectFrames.slice(terminalIndex + 1).some((message) => message.type === "state_update")).toBe(false);
    expect(reconnect.terminalReceiptsSent).toHaveLength(1);
    expect(reconnect.open).toBe(false);
    expect((adapter as unknown as { guestSessions: Map<number, unknown> }).guestSessions.has(1)).toBe(false);
    expect(events.some((event) => event.type === "playerReconnected")).toBe(false);
    expect(events.some((event) => event.type === "gameResumed")).toBe(false);
    expect(nativeWebSocketMocks.submitAction).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(nativeTerminalMocks.acknowledge).toHaveBeenCalledTimes(2));
    await vi.waitFor(() => expect((adapter as unknown as { nativeTerminalAcknowledged: boolean }).nativeTerminalAcknowledged).toBe(true));
    expect(persistenceMocks.clearGameStrict).toHaveBeenCalledWith("native-resume");
    expect((adapter as unknown as { terminalResultReceipts: Set<number> }).terminalResultReceipts.has(1)).toBe(true);
    expect((adapter as unknown as { disconnectedSeats: Map<number, unknown> }).disconnectedSeats.has(1)).toBe(false);
    adapter.dispose();
  });

  it("reattaches a seat suspended before its live native game ended to receive its final view", async () => {
    const { adapter, emitConnection } = makeNativeHost(2);
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
      .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);

    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    const start = adapter.initializeGame();
    await vi.waitFor(() => expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenCalledWith({ type: "Start" }));
    const liveSnapshot: EngineSnapshot = {
      state: remoteState("native P2P game started"),
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 1,
    };
    for (const [listener] of nativeWebSocketMocks.onEvent.mock.calls) {
      (listener as (event: WsAdapterEvent) => void)({
        type: "stateChanged",
        snapshot: liveSnapshot,
        events: [],
        serverRevision: 1,
      });
    }
    await start;
    await flushPromises(20);
    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "game_setup",
    );

    guest.simulateClose();
    await vi.waitFor(() => expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false));

    // The game ends while the seat is away. Its Full terminal delivery can be
    // recorded, but its own view is still the live revision it last received.
    const guestFinal = {
      ...remoteState("Full final view for 1"),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
      filteredFor: 1,
    } as unknown as GameState;
    const bridge = (adapter as unknown as {
      nativeBridge: {
        terminalDeliveries: Map<number, FullTerminalDelivery>;
        resumeGuest: (playerId: number) => Promise<unknown>;
      };
    }).nativeBridge;
    bridge.terminalDeliveries.set(1, {
      key: { game_code: "native-game", generation: 1 },
      terminalRevision: 2,
      deliveryId: "guest-delivery",
      credential: "guest-credential",
      display: { winner: 0, reason: "Full terminal reason" },
      finalView: guestFinal,
    });
    const resumeGuest = vi.spyOn(bridge, "resumeGuest");

    nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
    const attachCalls = nativeWebSocketMocks.initializePregame.mock.calls.length;
    const reconnecting = joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await vi.waitFor(() =>
      expect(nativeWebSocketMocks.initializePregame.mock.calls.length).toBe(attachCalls + 1),
    );
    await flushPromises(5);
    const listeners = nativeWebSocketMocks.onEvent.mock.calls;
    (listeners[listeners.length - 1][0] as (event: WsAdapterEvent) => void)({
      type: "stateChanged",
      snapshot: { state: guestFinal, legalResult: { actions: [], autoPassRecommended: false }, seq: 2 },
      events: [],
      serverRevision: 2,
    });
    const reconnect = await reconnecting;
    await flushPromises(20);

    expect(resumeGuest).toHaveBeenCalledWith(1);
    expect(nativeWebSocketMocks.openSockets.has(1)).toBe(true);
    const ack = (await reconnect.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "reconnect_ack",
    );
    expect(ack).toMatchObject({ assignedPlayerId: 1, revision: 2, state: guestFinal });
    adapter.dispose();
  });

  it("rejects a retained host terminal commitment that differs from recovered Full authority", async () => {
    const finalView = (playerId: number): GameState => ({
      ...remoteState(`retained terminal mismatch ${playerId}`),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
      eliminated_players: [],
      filteredFor: playerId,
    } as unknown as GameState);
    const hostFinal = finalView(0);
    const deliveries = new Map<string, FullTerminalDelivery>([
      ["native-host-token", {
        key: { game_code: "native-game", generation: 1 },
        terminalRevision: 12,
        deliveryId: "host-delivery",
        credential: "host-credential",
        display: { winner: 0, reason: "Full terminal reason" },
        finalView: hostFinal,
      }],
      ["native-guest-token", {
        key: { game_code: "native-game", generation: 1 },
        terminalRevision: 12,
        deliveryId: "guest-delivery",
        credential: "guest-credential",
        display: { winner: 0, reason: "Full terminal reason" },
        finalView: finalView(1),
      }],
    ]);
    nativeWebSocketMocks.initializePregame.mockRejectedValueOnce(new Error("Full session retired"));
    nativeTerminalMocks.bootstrap.mockImplementation(async (_url, _key, playerToken) =>
      deliveries.get(playerToken ?? "") ?? null);
    const { adapter } = makeNativeResumeHost({
      state: hostFinal,
      terminalResult: {
        key: "native-resume-session",
        lease: { sessionKey: "native-resume-session", hostIncarnation: "prior-host-incarnation" },
        recipient: 0,
        revision: 12,
        terminalId: "mismatched-durable-terminal",
        finalStateCommitment: "sha256:not-the-full-host-view",
        display: { winner: 0, reason: "Full terminal reason" },
      },
    });

    try {
      await expect(adapter.initialize()).rejects.toThrow("Retained P2P terminal result does not match Full final authority");
      expect(terminalMocks.commitP2PTerminalResult).not.toHaveBeenCalled();
    } finally {
      adapter.dispose();
    }
  });

  it("fans out recovered A2 terminal states before P2P terminal results", async () => {
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_HOST_ATTACHMENT);
    const { adapter } = makeNativeHost(3, { gameId: "unknown-concede-terminal", roomCode: "ABCDE" });
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    markStarted(adapter);

    const fullKey = { game_code: "native-game", generation: 1 };
    const finalView = (playerId: number): GameState => ({
      ...remoteState(`terminal final view ${playerId}`),
      waiting_for: { type: "GameOver", data: { winner: 2 } },
      eliminated_players: [1],
      filteredFor: playerId,
    } as unknown as GameState);
    const deliveries = new Map<string, FullTerminalDelivery>([
      ["native-host-token", {
        key: fullKey,
        terminalRevision: 11,
        deliveryId: "host-delivery",
        credential: "host-credential",
        display: { winner: 2, reason: "Full terminal reason" },
        finalView: finalView(0),
      }],
      ["native-seat-1", {
        key: fullKey,
        terminalRevision: 11,
        deliveryId: "seat-1-delivery",
        credential: "seat-1-credential",
        display: { winner: 2, reason: "Full terminal reason" },
        finalView: finalView(1),
      }],
      ["native-seat-2", {
        key: fullKey,
        terminalRevision: 11,
        deliveryId: "seat-2-delivery",
        credential: "seat-2-credential",
        display: { winner: 2, reason: "Full terminal reason" },
        finalView: finalView(2),
      }],
    ]);
    nativeTerminalMocks.bootstrap.mockImplementation(async (_url, _key, token) =>
      deliveries.get(token ?? "") ?? null);
    const host = adapter as unknown as {
      nativeBridge: {
        fullKey: typeof fullKey;
        playerTokens: Map<number, string>;
        clients: Map<number, unknown>;
        submitAction: (action: GameAction, playerId: number) => Promise<{ events: GameEvent[] }>;
        reconnectClient: (playerId: number, token: string) => Promise<unknown>;
      };
      playerTokens: Map<number, string>;
      guestSessions: Map<number, { send: (message: P2PMessage) => Promise<boolean>; close: () => void }>;
      concedeDisconnected: (pid: number) => Promise<void>;
      terminalResult: { revision: number; finalStateCommitment: string } | null;
    };
    const bridge = host.nativeBridge;
    bridge.fullKey = fullKey;
    bridge.playerTokens.set(1, "native-seat-1");
    bridge.playerTokens.set(2, "native-seat-2");
    let submissions = 0;
    bridge.submitAction = vi.fn(async () => {
      submissions += 1;
      throw new Error("response lost after terminal commit");
    });
    bridge.reconnectClient = vi.fn(async () => { throw new Error("Full session retired"); });
    host.playerTokens.set(1, "p2p-seat-1");
    host.playerTokens.set(2, "p2p-seat-2");
    const peerFrames: P2PMessage[] = [];
    host.guestSessions.set(2, {
      send: vi.fn(async (message) => { peerFrames.push(message); return true; }),
      close: vi.fn(),
    });

    await host.concedeDisconnected(1);

    const finalStateIndex = peerFrames.findIndex((message) =>
      message.type === "state_update" && message.revision === 11,
    );
    const terminalIndex = peerFrames.findIndex((message) => message.type === "terminal_result");
    const finalState = peerFrames[finalStateIndex] as Extract<P2PMessage, { type: "state_update" }>;
    const terminal = peerFrames[terminalIndex] as Extract<P2PMessage, { type: "terminal_result" }>;
    expect(submissions).toBe(1);
    expect(bridge.clients.size).toBe(0);
    expect(host.terminalResult?.revision).toBe(11);
    expect(finalState.state).toEqual(finalView(2));
    expect(terminal.result.finalStateCommitment).toBe(await p2pFinalStateCommitment(finalView(2)));
    expect(finalStateIndex).toBeGreaterThanOrEqual(0);
    expect(terminalIndex).toBeGreaterThan(finalStateIndex);
    expect(peerFrames.filter((message) => message.type === "player_conceded")).toHaveLength(1);
    expect(events.filter((event) => event.type === "playerConceded" && event.playerId === 1)).toHaveLength(1);
    expect(nativeTerminalMocks.acknowledge).not.toHaveBeenCalled();
    expect(persistenceMocks.clearGameStrict).not.toHaveBeenCalled();
    adapter.dispose();
  });

  it("ACKs Full terminal rows only after a durable matching P2P terminal receipt", async () => {
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockResolvedValue({
      playerId: 0,
      playerToken: "native-host-token",
      gameCode: "native-game",
      fullKey: { game_code: "native-game", generation: 1 },
    });
    const { adapter } = makeNativeHost(3, { gameId: "native-terminal-ack", roomCode: "ABCDE" });
    await adapter.initialize();

    const finalState = (playerId: number): GameState => ({
      ...remoteState(`final ${playerId}`),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
      eliminated_players: [],
      filteredFor: playerId,
    } as unknown as GameState);
    const hostState = finalState(0);
    const guestState = finalState(1);
    const secondGuestState = finalState(2);
    const fullKey = { game_code: "native-game", generation: 1 };
    const makeDelivery = (playerId: number, state: GameState): FullTerminalDelivery => ({
      key: fullKey,
      terminalRevision: 9,
      deliveryId: `delivery-${playerId}`,
      credential: `credential-${playerId}`,
      display: { winner: 0, reason: "Full result" },
      finalView: state,
    });
    const deliveries = new Map<number, FullTerminalDelivery>([
      [0, makeDelivery(0, hostState)],
      [1, makeDelivery(1, guestState)],
      [2, makeDelivery(2, secondGuestState)],
    ]);
    const order: string[] = [];
    persistenceMocks.clearGameStrict.mockImplementation(async () => { order.push("clear"); });
    nativeTerminalMocks.acknowledge.mockImplementation(async (_url, deliveryId) => {
      order.push(`ack:${deliveryId}`);
      return true;
    });

    type NativeView = { snapshot: EngineSnapshot; events: GameEvent[]; revision: number };
    const host = adapter as unknown as {
      nativeBridge: {
        playerTokens: Map<number, string>;
        latestViews: Map<number, NativeView>;
        terminalDeliveries: Map<number, FullTerminalDelivery>;
        playerIds: () => number[];
      };
      playerTokens: Map<number, string>;
      guestSessions: Map<number, { send: (message: P2PMessage) => Promise<boolean>; close: () => void }>;
      nativeDeliveredViews: Map<number, { revision: number; snapshot: EngineSnapshot }>;
      guestAckedRevisions: Map<number, number>;
      commitTerminalIfComplete: (snapshot: EngineSnapshot, revision: number) => Promise<boolean>;
      recordGuestAck: (pid: number, revision: number) => void;
      issuedTerminalResults: Map<number, P2PTerminalResult>;
      terminalResultReceipts: Set<number>;
      disconnectedSeats: Map<number, { disconnectedAt: number; timer: ReturnType<typeof setTimeout> | null }>;
      recordTerminalReceipt: (pid: number, session: never, result: P2PTerminalResult) => void;
      tryAcknowledgeNativeTerminal: () => Promise<void>;
      nativeTerminalAckReady: boolean;
      nativeTerminalAcknowledged: boolean;
    };
    const bridge = host.nativeBridge;
    host.nativeTerminalAckReady = true;
    bridge.playerTokens.set(1, "native-guest-token");
    bridge.playerTokens.set(2, "native-guest-token-2");
    for (const [playerId, delivery] of deliveries) {
      const state = delivery.finalView!;
      bridge.terminalDeliveries.set(playerId, delivery);
      bridge.latestViews.set(playerId, {
        snapshot: { state, legalResult: { actions: [], autoPassRecommended: false }, seq: playerId + 1 },
        events: [],
        revision: 9,
      });
      host.nativeDeliveredViews.set(playerId, {
        revision: 9,
        snapshot: { state, legalResult: { actions: [], autoPassRecommended: false }, seq: playerId + 1 },
      });
    }
    host.playerTokens.set(1, "p2p-guest-token");
    host.playerTokens.set(2, "p2p-guest-token-2");
    host.guestAckedRevisions.set(1, 8);
    host.guestAckedRevisions.set(2, 8);
    const sent: P2PMessage[] = [];
    const receiptSession = {
      send: vi.fn(async (message) => { sent.push(message); return true; }),
      close: vi.fn(),
    };
    host.guestSessions.set(1, receiptSession);
    const secondReceiptSession = {
      send: vi.fn(async (message) => { sent.push(message); return true; }),
      close: vi.fn(),
    };
    host.guestSessions.set(2, secondReceiptSession);

    const snapshot: EngineSnapshot = {
      state: hostState,
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 1,
    };
    expect(await host.commitTerminalIfComplete(snapshot, 9)).toBe(true);
    expect(sent).toContainEqual(expect.objectContaining({ type: "terminal_result", result: expect.objectContaining({ recipient: 1 }) }));
    expect(sent).toContainEqual(expect.objectContaining({ type: "terminal_result", result: expect.objectContaining({ recipient: 2 }) }));
    expect(nativeTerminalMocks.acknowledge).not.toHaveBeenCalled();
    expect(persistenceMocks.clearGameStrict).not.toHaveBeenCalled();

    host.recordGuestAck(1, 9);
    host.recordGuestAck(2, 9);
    await host.tryAcknowledgeNativeTerminal();
    expect(nativeTerminalMocks.acknowledge).not.toHaveBeenCalled();
    const issued = host.issuedTerminalResults.get(1);
    expect(issued).toEqual(expect.objectContaining({ recipient: 1, revision: 9 }));
    host.recordTerminalReceipt(1, receiptSession as never, issued!);
    // A receipt remains sufficient after this guest disconnects; the later
    // participant's receipt can now finish cleanup without waiting on it.
    host.disconnectedSeats.set(1, { disconnectedAt: Date.now(), timer: null });
    host.guestSessions.delete(1);
    expect(host.terminalResultReceipts.has(1)).toBe(true);
    expect(nativeTerminalMocks.acknowledge).not.toHaveBeenCalled();
    const secondIssued = host.issuedTerminalResults.get(2)!;
    host.recordTerminalReceipt(2, secondReceiptSession as never, secondIssued);
    expect(host.terminalResultReceipts).toEqual(new Set([1, 2]));
    expect(host.nativeTerminalAckReady).toBe(true);
    expect(bridge.playerIds()).toEqual([0, 1, 2]);
    await host.tryAcknowledgeNativeTerminal();
    await vi.waitFor(() => expect(order).toEqual(["clear", "ack:delivery-0", "ack:delivery-1", "ack:delivery-2"]));
    expect(persistenceMocks.saveFullTerminalCleanupStrict).toHaveBeenCalledOnce();
    expect(host.nativeTerminalAcknowledged).toBe(true);

    await host.commitTerminalIfComplete(snapshot, 9);
    expect(order).toHaveLength(4);
    adapter.dispose();
  });

  it("accepts only an exact terminal receipt from the authenticated recipient session", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    const guestOne = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const guestTwo = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    guestOne.stopReceipting();
    guestTwo.stopReceipting();
    await adapter.initializeGame();

    const host = adapter as unknown as {
      authority: { sessionKey: string; hostIncarnation: string };
      sessionKey: string;
      authoritativeRevision: number;
      terminalResult: P2PTerminalResult | null;
      guestSessions: Map<number, never>;
      terminalResultForRecipient: (pid: number, state: GameState, revision: number) => Promise<P2PTerminalResult>;
      sendTerminalResult: (pid: number, session: never, result: P2PTerminalResult) => Promise<boolean>;
      terminalResultReceipts: Set<number>;
    };
    const finalState = {
      ...remoteState("receipt binding"),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    const revision = host.authoritativeRevision;
    host.terminalResult = {
      key: host.sessionKey,
      lease: host.authority,
      recipient: 0,
      revision,
      terminalId: "host-terminal-for-receipt-binding",
      finalStateCommitment: await p2pFinalStateCommitment(finalState),
      display: { winner: 0, reason: "Game complete" },
    };
    const issued = await host.terminalResultForRecipient(1, finalState, revision);
    expect(await host.sendTerminalResult(1, host.guestSessions.get(1)!, issued)).toBe(true);
    await guestOne.getSentMessages();

    // A second authenticated player cannot receipt another recipient's statement.
    await guestTwo.simulateData({ type: "terminal_result_receipt", result: issued, authority: host.authority });
    // Nor can a current recipient receipt a statement with any changed binding.
    const forged = [
      { ...issued, key: "other-session" },
      { ...issued, lease: { ...issued.lease, sessionKey: "other-session" } },
      { ...issued, lease: { ...issued.lease, hostIncarnation: "old-incarnation" } },
      { ...issued, recipient: 2 },
      { ...issued, revision: issued.revision + 1 },
      { ...issued, terminalId: `${issued.terminalId}:stale` },
      { ...issued, finalStateCommitment: `sha256:${"0".repeat(64)}` },
      { ...issued, display: { ...issued.display, reason: "forged display" } },
    ];
    for (const result of forged) {
      await guestOne.simulateData({ type: "terminal_result_receipt", result, authority: host.authority });
    }
    await guestOne.simulateData({ type: "terminal_result_receipt", result: issued, authority: {
      ...host.authority,
      hostIncarnation: "old-incarnation",
    } });
    await guestOne.simulateData({ type: "terminal_result_receipt", result: issued });
    expect(host.terminalResultReceipts.has(1)).toBe(false);

    await guestOne.simulateData({ type: "terminal_result_receipt", result: issued, authority: host.authority });
    await guestOne.simulateData({ type: "terminal_result_receipt", result: issued, authority: host.authority });
    expect(host.terminalResultReceipts).toEqual(new Set([1]));
    adapter.dispose();
  });

  it("rejects construction with playerCount outside 2-6", () => {
    const { peer, onGuestConnected } = createFakePeer();
    const hostDeck = {
      player: { main_deck: [], sideboard: [] },
      opponent: { main_deck: [], sideboard: [] },
      ai_decks: [],
    };
    expect(
      () => new P2PHostAdapter(hostDeck, peer as unknown as Peer, onGuestConnected, 1),
    ).toThrow("P2P supports 2-6 players");
    expect(
      () => new P2PHostAdapter(hostDeck, peer as unknown as Peer, onGuestConnected, 7),
    ).toThrow("P2P supports 2-6 players");
  });

  it("claims the engine through the atomic host-start call, never a client flag flip", async () => {
    // The engine's multiplayer flag is process-wide and nothing ever clears it,
    // so an open host lobby must leave zero engine footprint. The claim belongs
    // to the engine, made inside the same call that installs the game: a client
    // flag flip followed by a separate install is two round-trips, and a local
    // `initializeGame` sharing this worker can land between them.
    const { adapter } = makeHost(2);
    expect(mockSetMultiplayerMode).not.toHaveBeenCalled();

    await adapter.initialize();

    expect(mockSetMultiplayerMode).not.toHaveBeenCalled();

    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: {
          type: "Ai",
          data: { difficulty: "Medium", deck: { type: "Random" } },
        },
      },
    });
    await adapter.initializeGame();

    expect(mockInitializeHostGame).toHaveBeenCalledTimes(1);
    expect(mockSetMultiplayerMode).not.toHaveBeenCalled();
  });

  /**
   * CR 903.13f(3): a draft that contained Commander Masters boosters grants the
   * partner ability, for deckbuilding purposes, to any card that can be a
   * commander by itself whose color identity is one or fewer colors. The engine
   * computes that grant from the deck payload's `draft_set_codes`.
   *
   * `startPregameGameInner` REBUILDS the deck payload field-by-field before
   * `initializeMultiplayerHostGame`, so declaring the field on `DeckListPayload`
   * is NOT sufficient on its own — an unnamed field is silently discarded and
   * the grant vanishes with it. This row is red exactly when the reconstruction
   * misses it, and green under the declaration alone would be the bug.
   *
   * BOTH codes, not one: the rule asks what the draft CONTAINED, so a mixed
   * CMM+CLB draft that forwarded a single representative code could drop the
   * very set the grant keys on.
   */
  it.each([
    { pool: ["Cube A", "Cube A", "Undealt sentinel"] }, { pool: [] }, { pool: undefined },
  ])("carries the pod's metadata through the rebuilt payload to the engine: $pool", async ({ pool }) => {
    const { peer, onGuestConnected } = createFakePeer();
    const adapter = new P2PHostAdapter(
      {
        player: { main_deck: ["Mountain"], sideboard: [], commander: ["Human Legend"] },
        opponent: { main_deck: ["Forest"], sideboard: [] },
        ai_decks: [],
        draft_set_codes: ["CMM", "CLB"],
        booster_pack_pool: pool,
      },
      peer as unknown as Peer,
      onGuestConnected,
      2,
      commanderDraftConfig(),
    );
    await adapter.initialize();

    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } },
      },
    });
    await adapter.startPregameGame();

    // Reach guard: the payload really was built and handed to the engine, so an
    // absent field below is a real omission rather than a dead harness.
    expect(mockInitializeHostGame).toHaveBeenCalledTimes(1);
    // The mock is declared parameterless, so its recorded args need a cast to
    // be read at all — the same reason `nativeWebSocketMocks.onEvent`'s
    // recorded handler is cast where it is read.
    const [payload] = mockInitializeHostGame.mock.calls[0] as unknown as [
      { draft_set_codes?: string[]; booster_pack_pool?: string[] },
    ];
    expect(payload.draft_set_codes).toEqual(["CMM", "CLB"]);
    expect(payload.booster_pack_pool).toEqual(pool);
  });

  it("binds Commander draft sleeves by assigned game seat when guests connect out of pod order", async () => {
    const { peer, onGuestConnected, emitConnection } = createFakePeer();
    const player = {
      main_deck: ["Mountain"], sideboard: [], commander: ["Host Commander"],
      sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" },
    } as const;
    const adapter = new P2PHostAdapter(
      { player, opponent: { main_deck: [], sideboard: [] }, ai_decks: [], draft_set_codes: ["CMM"] },
      peer as unknown as Peer, onGuestConnected, 4, commanderDraftConfig(),
    );
    await adapter.initialize();
    mocks.applySeatMutation.mockImplementationOnce(async (stateJson: string, mutationJson: string) => {
      const state = JSON.parse(stateJson) as { seats: unknown[] };
      const { data } = JSON.parse(mutationJson) as { data: { seatIndex: number; kind: unknown } };
      state.seats[data.seatIndex] = data.kind;
      return {
        state,
        delta: {
          mutatedSeats: [data.seatIndex], invalidatedTokens: [], removedAi: [],
          newAi: [[data.seatIndex, "Medium", { main_deck: ["Swamp"], sideboard: [], commander: [] }]],
          renumbering: null, nowStarted: false,
        },
      } as unknown as Awaited<ReturnType<typeof mocks.applySeatMutation>>;
    });
    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 2,
        kind: { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } },
      },
    });
    mocks.decodeDeckSleeve.mockImplementation(async (sleeve: unknown) => sleeve);
    const podSeat3 = {
      main_deck: ["Island"], sideboard: [], commander: ["Third Commander"],
      sleeve: { type: "Pattern", pattern: "Waves", color: "#082d39" },
    };
    const podSeat1 = {
      main_deck: ["Forest"], sideboard: [], commander: ["First Commander"],
      sleeve: { type: "Pattern", pattern: "Panel", color: "#213626" },
    };
    const third = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: podSeat3 } });
    const first = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: podSeat1 } });

    await adapter.startPregameGame();

    const [payload] = mockInitializeHostGame.mock.calls[0] as unknown as [
      { player: SubmissionDeck; opponent: SubmissionDeck; ai_decks: SubmissionDeck[] },
    ];
    const bySeat = [payload.player, payload.opponent, ...payload.ai_decks];
    expect(bySeat.map((deck) => deck.sleeve)).toEqual([
      player.sleeve, podSeat3.sleeve, undefined, podSeat1.sleeve,
    ]);
    await vi.waitFor(async () => {
      expect(await third.getSentMessages()).toContainEqual(expect.objectContaining({ type: "game_setup", assignedPlayerId: 1 }));
      expect(await first.getSentMessages()).toContainEqual(expect.objectContaining({ type: "game_setup", assignedPlayerId: 3 }));
    });
    adapter.dispose();
  });

  it("does not reinitialize the host during the lobby-to-game handoff", async () => {
    const { adapter } = makeHost(2);

    await Promise.all([adapter.initialize(), adapter.initialize()]);
    await adapter.initialize();

    expect(mockInitialize).toHaveBeenCalledTimes(1);
    expect(mockSetMultiplayerMode).not.toHaveBeenCalled();
  });

  it("fences a stale host when a same-session resume claims a new incarnation", async () => {
    const persistedSession = {
      gameId: "lease-game",
      roomCode: "ABCDE",
      sessionKey: "stable-p2p-session",
      useBroker: false,
      playerTokens: {},
      guestDecks: {},
      kickedTokens: [],
      eliminatedSeats: [],
      playerCount: 2,
      hostDeckData: {
        player: { main_deck: ["Mountain"], sideboard: [] },
        opponent: { main_deck: ["Forest"], sideboard: [] },
        ai_decks: [],
      },
      gameStarted: false,
    };
    const stalePeer = createFakePeer();
    const currentPeer = createFakePeer();
    const stale = new P2PHostAdapter(
      persistedSession.hostDeckData,
      stalePeer.peer as unknown as Peer,
      stalePeer.onGuestConnected,
      2,
      undefined,
      undefined,
      5_000,
      undefined,
      true,
      undefined,
      { gameId: "lease-game", roomCode: "ABCDE", resumeData: { session: persistedSession } },
    );
    await stale.initialize();

    const current = new P2PHostAdapter(
      persistedSession.hostDeckData,
      currentPeer.peer as unknown as Peer,
      currentPeer.onGuestConnected,
      2,
      undefined,
      undefined,
      5_000,
      undefined,
      true,
      undefined,
      { gameId: "lease-game", roomCode: "ABCDE", resumeData: { session: persistedSession } },
    );
    await current.initialize();

    const staleGuest = new FakeOpenableConnection();
    stalePeer.emitConnection(staleGuest as unknown as DataConnection);
    staleGuest.fireOpen();
    await flushPromises();
    expect(await staleGuest.getSentMessages()).toContainEqual({
      type: "reconnect_rejected",
      reason: "Host session superseded",
    });

    const currentGuest = await joinGuest(currentPeer.emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    await flushPromises();
    expect(current.getPlayerSlots()[1]?.kind.type).toBe("JoinedHuman");
    expect((await currentGuest.getSentMessages()).some(
      (message) => (message as { authority?: { sessionKey?: string } }).authority?.sessionKey === "stable-p2p-session",
    )).toBe(true);

    stale.dispose();
    current.dispose();
  });

  it("fences a stale resume after restore before publishing or clearing state", async () => {
    const restored = deferred<RestoredGameStateResult>();
    mocks.resumeMultiplayerHostState.mockImplementationOnce(() => restored.promise);
    const stale = makeResumedHost();
    const staleInitialize = stale.adapter.initialize();
    await vi.waitFor(() => expect(mocks.resumeMultiplayerHostState).toHaveBeenCalledOnce());

    const current = makeResumedHost();
    await current.adapter.initialize();
    persistenceMocks.clearGame.mockClear();
    persistenceMocks.saveResumableGameStrict.mockClear();
    terminalMocks.commitP2PTerminalResult.mockClear();
    mocks.releaseHostSession.mockClear();

    restored.resolve({
      snapshot: {
        state: {
          players: [],
          objects: {},
          waiting_for: { type: "GameOver", data: { winner: 0 } },
        } as unknown as GameState,
        legalResult: { actions: [], autoPassRecommended: false },
        seq: 1,
      },
      presentation: {
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      },
    });

    await expect(staleInitialize).rejects.toThrow("Host session superseded");
    expect(mocks.releaseHostSession).toHaveBeenCalledWith(true, expect.any(Symbol));
    expect(persistenceMocks.clearGame).not.toHaveBeenCalled();
    expect(persistenceMocks.saveResumableGameStrict).not.toHaveBeenCalled();
    expect(terminalMocks.commitP2PTerminalResult).not.toHaveBeenCalled();

    stale.adapter.dispose();
    current.adapter.dispose();
  });

  it("persists resumed authority before acknowledging a reconnect", async () => {
    const persisted = deferred<void>();
    persistenceMocks.saveResumableGameStrict.mockImplementationOnce(() => persisted.promise);
    const { adapter, emitConnection } = makeResumedHost();

    const initialize = adapter.initialize();
    await flushPromises();
    expect(mocks.resumeMultiplayerHostState).toHaveBeenCalledOnce();
    expect(persistenceMocks.saveResumableGameStrict).toHaveBeenCalledOnce();

    const reconnect = new FakeOpenableConnection();
    const send = vi.spyOn(reconnect, "send");
    emitConnection(reconnect as unknown as DataConnection);
    reconnect.fireOpen();
    // Full dispatch waits for readiness; release persistence before awaiting it.
    const receivedReconnect = reconnect.simulateData({
      type: "reconnect",
      playerToken: "guest-token",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    });
    await flushPromises();

    expect(send).not.toHaveBeenCalled();

    persisted.resolve();
    await initialize;
    await receivedReconnect;
    await flushPromises();

    await vi.waitFor(async () => {
      expect(await reconnect.getSentMessages()).toContainEqual(expect.objectContaining({ type: "reconnect_ack" }));
    });
    expect(persistenceMocks.saveResumableGameStrict.mock.invocationCallOrder[0])
      .toBeLessThan(send.mock.invocationCallOrder[0]!);
    adapter.dispose();
  });

  it("lapses a restored overdue spoken payment on its own clock while the payer is away", async () => {
    // Toy Boat's payment was mid-window when the host page closed. The payer
    // (seat 1) never returns; the resumed authority must still lapse it.
    const overdue = {
      players: [],
      objects: {},
      waiting_for: { type: "UnlessPayment", data: { player: 1 } },
      say_payment: { id: 9, owed: 2, said: 1, clock_ms: 0, last_seq: 1, deadline_ms: Date.now() - 1 },
    };
    mocks.getState.mockResolvedValue(overdue as never);
    // The engine lapses the payment on the authority's expiry report.
    mocks.submitAction.mockImplementationOnce(async () => {
      mocks.getState.mockResolvedValue({
        players: [],
        objects: {},
        waiting_for: { type: "Priority", data: { player: 0 } },
      });
      return { events: [] };
    });
    const { adapter } = makeResumedHost();
    try {
      await adapter.initialize();
      await vi.waitFor(() => expect(mocks.submitAction).toHaveBeenCalledWith(
        expect.objectContaining({
          type: "SayPhrase",
          data: expect.objectContaining({ payment: 9, seq: 0, report: "Expiry" }),
        }),
        1,
      ));
      expect(mocks.submitAction).toHaveBeenCalledTimes(1);
    } finally {
      adapter.dispose();
    }
  });

  // Issue #9527: a refreshed host labelled its guest "Opp 2" because the
  // guest's join-time display name was never persisted and the resumed host
  // never re-announced seat names to its own UI.
  it("keeps a guest's display name across a host refresh", async () => {
    const { adapter: original, emitConnection } = makeHost(2, 5_000, undefined, {
      gameId: "names-game",
      roomCode: "ABCDE",
    });
    await original.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Forest"], sideboard: [] } },
      displayName: "Bioplay",
    });
    await original.initializeGame();
    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object" && message !== null && (message as { type: string }).type === "game_setup",
    );
    const savedCalls = persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<
      [string, PersistedP2PHostSession]
    >;
    const savedSession = savedCalls[savedCalls.length - 1]![1];
    expect(savedSession.guestNames).toEqual({ 1: "Bioplay" });
    original.dispose();

    const { adapter: resumed, emitConnection: emitResumedConnection } = makeResumedHost(savedSession);
    const hostEvents: P2PAdapterEvent[] = [];
    resumed.onEvent((event) => hostEvents.push(event));
    await resumed.initialize();

    expect(hostEvents).toContainEqual({
      type: "playerIdentity",
      playerId: 0,
      playerNames: expect.objectContaining({ 1: "Bioplay" }),
    });

    const reconnected = await joinGuest(emitResumedConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();
    expect(await reconnected.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "reconnect_ack",
      playerNames: expect.objectContaining({ 1: "Bioplay" }),
    }));
    resumed.dispose();

    // IndexedDB reads use a TypeScript type assertion, so older or malformed
    // stored field values can still reach the adapter's rehydration boundary.
    for (const guestNames of ["Bioplay", ["Unused", "Impostor"], { 1: 0 }, undefined]) {
      const { adapter: fallback } = makeResumedHost({
        ...savedSession,
        guestNames: guestNames as unknown as PersistedP2PHostSession["guestNames"],
      });
      const fallbackEvents: P2PAdapterEvent[] = [];
      fallback.onEvent((event) => fallbackEvents.push(event));
      await fallback.initialize();
      expect(fallbackEvents).toContainEqual({
        type: "playerIdentity",
        playerId: 0,
        playerNames: { 0: "Host" },
      });
      fallback.dispose();
    }
  });

  // Issue #9527, native authority: a host that delegated to its local
  // phase-server resumes without a WASM snapshot and must still re-announce
  // its guests' persisted names.
  it("re-announces persisted guest names when a native host resumes", async () => {
    const { adapter: original, emitConnection } = makeNativeHost(2, {
      gameId: "native-names-game",
      roomCode: "ABCDE",
    });
    const fullKey = { game_code: "native-game", generation: 1 };
    const hostAttachment = { ...NATIVE_HOST_ATTACHMENT, fullKey };
    const guestAttachment = { ...NATIVE_GUEST_ATTACHMENT, fullKey };
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(hostAttachment)
      .mockResolvedValueOnce(guestAttachment);

    await original.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Forest"], sideboard: [] } },
      displayName: "Bioplay",
    });
    const start = original.initializeGame();
    await vi.waitFor(() => expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenCalledWith({ type: "Start" }));
    const snapshot: EngineSnapshot = {
      state: remoteState("native named guest game started"),
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 1,
    };
    const nativeListeners = nativeWebSocketMocks.onEvent.mock.calls.map(
      ([listener]) => listener as (event: WsAdapterEvent) => void,
    );
    expect(nativeListeners).toHaveLength(2);
    for (const onNativeEvent of nativeListeners) {
      onNativeEvent({ type: "stateChanged", snapshot, events: [], serverRevision: 1 });
    }
    await start;
    await flushPromises(20);

    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object" && message !== null && (message as { type: string }).type === "game_setup",
    );
    expect(setup?.playerToken).toBeDefined();
    const savedCalls = persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<
      [string, PersistedP2PHostSession]
    >;
    const savedSession = savedCalls[savedCalls.length - 1]![1];
    expect(savedSession.guestNames).toEqual({ 1: "Bioplay" });
    expect(savedSession.seatState?.seats[1]).toEqual({ type: "JoinedHuman" });
    expect(savedSession.playerTokens[1]).toBe(setup!.playerToken);
    expect(savedSession.guestDecks[1]).toEqual({ main_deck: ["Forest"], sideboard: [], printings: [] });
    expect(savedSession.nativeSession?.playerTokens).toEqual({ 0: "native-host-token", 1: "native-guest-token" });
    original.dispose();

    const { peer, onGuestConnected, emitConnection: emitResumedConnection } = createFakePeer();
    const resumed = new P2PHostAdapter(
      savedSession.hostDeckData as ConstructorParameters<typeof P2PHostAdapter>[0],
      peer as unknown as Peer,
      onGuestConnected,
      2,
      commanderConfig(),
      undefined,
      5_000,
      undefined,
      true,
      undefined,
      {
        gameId: "native-names-game",
        roomCode: "ABCDE",
        resumeData: { session: savedSession },
      },
      {},
    );
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(hostAttachment)
      .mockResolvedValueOnce(guestAttachment);
    const hostEvents: P2PAdapterEvent[] = [];
    resumed.onEvent((event) => hostEvents.push(event));

    await resumed.initialize();

    expect(hostEvents).toContainEqual({
      type: "playerIdentity",
      playerId: 0,
      playerNames: expect.objectContaining({ 1: "Bioplay" }),
    });
    const resumedNativeListeners = nativeWebSocketMocks.onEvent.mock.calls.slice(-2).map(
      ([listener]) => listener as (event: WsAdapterEvent) => void,
    );
    for (const onNativeEvent of resumedNativeListeners) {
      onNativeEvent({ type: "stateChanged", snapshot, events: [], serverRevision: 2 });
    }
    await vi.waitFor(() => expect(hostEvents).toContainEqual(expect.objectContaining({ type: "stateChanged" })));

    const reconnected = await joinGuest(emitResumedConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();
    expect(await reconnected.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "reconnect_ack",
      playerNames: expect.objectContaining({ 1: "Bioplay" }),
    }));
    resumed.dispose();
  });

  it("releases unpublished resumed authority after a strict-save failure without acknowledging guests", async () => {
    persistenceMocks.saveResumableGameStrict.mockRejectedValueOnce(new Error("IndexedDB unavailable"));
    const { adapter, emitConnection } = makeResumedHost();
    const authority = (adapter as unknown as { authority: { sessionKey: string; hostIncarnation: string } }).authority;

    const initialize = adapter.initialize();
    await flushPromises();
    const reconnect = new FakeOpenableConnection();
    emitConnection(reconnect as unknown as DataConnection);
    reconnect.fireOpen();
    await reconnect.simulateData({
      type: "reconnect",
      playerToken: "guest-token",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    });

    await expect(initialize).rejects.toThrow("IndexedDB unavailable");
    await flushPromises();

    expect(ownsP2PHostLease(authority)).toBe(false);
    expect(mocks.releaseHostSession).toHaveBeenCalledWith(true, expect.any(Symbol));
    expect(await reconnect.getSentMessages()).toEqual([]);
  });

  it("commits a terminal resumed result before clearing its stale resumable save or publishing it", async () => {
    const terminalState = {
      players: [],
      objects: {},
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    mocks.resumeMultiplayerHostState.mockResolvedValueOnce({
      snapshot: {
        state: terminalState,
        legalResult: { actions: [], autoPassRecommended: false },
        seq: 1,
      },
      presentation: {
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      },
    });
    (mockGetViewerSnapshot as unknown as { mockResolvedValue: (value: unknown) => void }).mockResolvedValue({
      state: terminalState,
      actions: [],
      autoPassRecommended: false,
    });
    const committed = deferred<boolean>();
    terminalMocks.commitP2PTerminalResult.mockImplementationOnce(() => committed.promise);
    const { adapter, emitConnection } = makeResumedHost();

    const initialize = adapter.initialize();
    await vi.waitFor(() => expect(terminalMocks.commitP2PTerminalResult).toHaveBeenCalledOnce());
    expect(persistenceMocks.clearGame).not.toHaveBeenCalled();

    const reconnect = new FakeOpenableConnection();
    const send = vi.spyOn(reconnect, "send");
    emitConnection(reconnect as unknown as DataConnection);
    reconnect.fireOpen();
    // Full dispatch waits for readiness; release the terminal commit first.
    const receivedReconnect = reconnect.simulateData({
      type: "reconnect",
      playerToken: "guest-token",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    });
    await flushPromises();
    expect(send).not.toHaveBeenCalled();

    committed.resolve(true);
    await initialize;
    await receivedReconnect;
    await flushPromises();

    await vi.waitFor(async () => {
      expect((await reconnect.getSentMessages()).map((message) => (message as { type: string }).type))
        .toEqual(["reconnect_ack", "terminal_result"]);
    });
    expect(persistenceMocks.clearGame).toHaveBeenCalledWith("resume-game");
    expect(terminalMocks.commitP2PTerminalResult.mock.invocationCallOrder[0])
      .toBeLessThan(persistenceMocks.clearGame.mock.invocationCallOrder[0]!);
    expect(persistenceMocks.clearGame.mock.invocationCallOrder[0])
      .toBeLessThan(send.mock.invocationCallOrder[0]!);
    adapter.dispose();
  });

  it("re-sends a terminal reconnect handoff whose state ACK was lost until the ACK arrives", async () => {
    const terminalState = {
      players: [],
      objects: {},
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    mocks.resumeMultiplayerHostState.mockResolvedValueOnce({
      snapshot: {
        state: terminalState,
        legalResult: { actions: [], autoPassRecommended: false },
        seq: 1,
      },
      presentation: {
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      },
    });
    (mockGetViewerSnapshot as unknown as { mockResolvedValue: (value: unknown) => void }).mockResolvedValue({
      state: terminalState,
      actions: [],
      autoPassRecommended: false,
    });
    const { adapter, emitConnection } = makeResumedHost();
    await adapter.initialize();
    const host = adapter as unknown as { queueLaggingRedeliveries: () => void };
    const reconnect = new FakeOpenableConnection();
    const sentTypes = async () =>
      (await reconnect.getSentMessages()).map((message) => (message as { type: string }).type);

    reconnect.stopAcking();
    emitConnection(reconnect as unknown as DataConnection);
    reconnect.fireOpen();
    await reconnect.simulateData({
      type: "reconnect",
      playerToken: "guest-token",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    });
    await vi.waitFor(async () => expect(await sentTypes()).toEqual(["reconnect_ack"]));

    // The guest's ACK of the handoff never reached the host. A sweep while it
    // is still silent re-sends the handoff state and nothing else.
    host.queueLaggingRedeliveries();
    await vi.waitFor(async () => expect(await sentTypes()).toEqual(["reconnect_ack", "state_update"]));

    reconnect.resumeAcking();
    host.queueLaggingRedeliveries();
    await vi.waitFor(async () => {
      expect(await sentTypes()).toEqual(["reconnect_ack", "state_update", "state_update", "terminal_result"]);
    });
    const resent = (await reconnect.getSentMessages())[2] as { revision?: number; state?: GameState };
    const handoff = (await reconnect.getSentMessages())[0] as { revision?: number };
    expect(resent.revision).toBe(handoff.revision);
    expect(resent.state?.waiting_for.type).toBe("GameOver");

    // Once the terminal result is delivered, the sweep has nothing left to re-send.
    host.queueLaggingRedeliveries();
    await flushPromises();
    expect(await sentTypes()).toHaveLength(4);
    adapter.dispose();
  });

  it("consumes a resumed automation result exactly once", async () => {
    const restored: RestoredGameStateResult = {
      snapshot: {
        state: remoteState("resumed"),
        legalResult: { actions: [], autoPassRecommended: false },
        seq: 1,
      },
      presentation: {
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      },
    };
    mocks.resumeMultiplayerHostState.mockResolvedValueOnce(restored);
    const { adapter } = makeResumedHost();

    await adapter.initialize();
    await adapter.initialize();

    expect(mocks.resumeMultiplayerHostState).toHaveBeenCalledOnce();
    await expect(adapter.resumeRestoredGameState()).resolves.toBe(restored);
    await expect(adapter.resumeRestoredGameState()).resolves.toBeNull();
    adapter.dispose();
  });

  it("retries failed initialization without duplicating guest connections", async () => {
    const { adapter, emitConnection } = makeHost(2);
    mockInitialize
      .mockRejectedValueOnce(new Error("worker startup failed"))
      .mockResolvedValueOnce(undefined);

    await expect(adapter.initialize()).rejects.toThrow("worker startup failed");
    await adapter.initialize();

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    await flushPromises(20);

    expect(mockInitialize).toHaveBeenCalledTimes(2);
    expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual([
      "HostHuman",
      "JoinedHuman",
    ]);
    const messages = await guest.getSentMessages();
    expect(messages.filter((message) => (message as { type?: string }).type === "seat_snapshot"))
      .toHaveLength(1);
    expect(messages.some((message) => (message as { type?: string }).type === "kick")).toBe(false);
  });

  it.each(["browser", "native guest attachment fallback"])(
    "keeps saved AI deck registrations private in %s lobbies",
    async (mode) => {
      const usesNative = mode === "native guest attachment fallback";
      const { adapter, emitConnection } = usesNative ? makeNativeHost(3) : makeHost(3);
      if (usesNative) {
        nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
        nativeWebSocketMocks.initializePregame
          .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
          .mockRejectedValueOnce(new Error("native guest unavailable"));
      }

      const savedDeck = {
        main_deck: ["Forest"], sideboard: ["Negate"], commander: [],
        attraction_deck: ["Clown Extruder"],
        contraption_deck: ["Arms Depot"],
        sticker_sheets: ["Playable Delusionary Hydra"],
        planar_deck: ["Academy at Tolaria West"],
        scheme_deck: ["A Display of My Dark Power"],
      };
      const savedAi: SeatKind = { type: "Ai", data: { difficulty: "Medium", deck: { type: "DeckList", data: savedDeck } } };
      const updatedAi: SeatKind = { type: "Ai", data: { ...savedAi.data, difficulty: "Hard" } };
      const publicAi: SeatKind = { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } };
      const publicUpdatedAi: SeatKind = { type: "Ai", data: { ...publicAi.data, difficulty: "Hard" } };
      for (const kind of [savedAi, updatedAi]) {
        mocks.applySeatMutation.mockImplementationOnce(async (stateJson) => {
          const state = JSON.parse(stateJson) as SeatState;
          state.seats[1] = kind;
          return {
            state,
            delta: {
              mutatedSeats: [1], invalidatedTokens: [], removedAi: [],
              newAi: [[1, kind.data.difficulty, savedDeck]], renumbering: null, nowStarted: false,
            },
          } as never;
        });
      }

      try {
        await adapter.initialize();
        expect(adapter.usesNativeEngine()).toBe(usesNative);
        await adapter.applySeatMutation({ type: "SetKind", data: { seatIndex: 1, kind: savedAi } });
        const guest = await joinGuest(emitConnection, {
          type: "guest_deck",
          deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
        });
        await vi.waitFor(async () => {
          expect(await guest.getSentMessages()).toContainEqual(expect.objectContaining({
            type: "seat_snapshot", view: expect.objectContaining({
              seats: [{ type: "HostHuman" }, publicAi, { type: "JoinedHuman" }],
            }),
          }));
        });
        expect(adapter.usesNativeEngine()).toBe(false);
        expect(adapter.getPlayerSlots()[1].kind).toEqual(savedAi);

        await adapter.applySeatMutation({
          type: "SetKind", data: { seatIndex: 1, kind: updatedAi, expectedKind: savedAi },
        });
        await vi.waitFor(async () => {
          const messages = await guest.getSentMessages() as P2PMessage[];
          const mutationIndex = messages.findIndex((message) => message.type === "seat_mutate");
          expect(messages[mutationIndex]).toMatchObject({
            type: "seat_mutate", mutation: {
              type: "SetKind", data: { seatIndex: 1, kind: publicUpdatedAi, expectedKind: publicAi },
            },
          });
          expect(messages.slice(mutationIndex + 1).find((message) => message.type === "seat_snapshot")?.view.seats)
            .toEqual([{ type: "HostHuman" }, publicUpdatedAi, { type: "JoinedHuman" }]);
          const wire = JSON.stringify(messages);
          for (const section of Object.keys(savedDeck)) {
            expect(wire).not.toContain(`"${section}"`);
          }
        });
        expect(adapter.getPlayerSlots()[1].kind).toEqual(updatedAi);
      } finally {
        adapter.dispose();
      }
    },
  );

  it("rejects a non-Oathbreaker guest signature spell before game setup", async () => {
    mockEvaluateDeckFormatGate.mockResolvedValueOnce({
      compatible: false,
      reasons: ["Commander does not use a signature spell slot"],
    });
    const { adapter, emitConnection } = makeHost(2, 5_000, commanderConfig());
    await adapter.initialize();

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: {
        player: {
          main_deck: ["Plains"],
          sideboard: [],
          commander: ["Legal Commander"],
          companion: [],
          signature_spell: ["Invalid Signature Spell"],
        },
      },
    });
    await flushPromises(20);

    expect(mockEvaluateDeckFormatGate).toHaveBeenCalledWith({
      attraction_deck: [],
      contraption_deck: [],
      sticker_sheets: [],
      main_deck: ["Plains"],
      sideboard: [],
      commander: ["Legal Commander"],
      companion: [],
      signature_spell: ["Invalid Signature Spell"],
      selected_format: "Commander",
    });
    // The UI-hint function must not be what decides a kick.
    expect(mockCheckDeckCompatibility).not.toHaveBeenCalled();
    expect(mockInitializeHostGame).not.toHaveBeenCalled();

    const kicked = (await guest.getSentMessages()).find(
      (message) =>
        typeof message === "object"
        && message !== null
        && (message as { type: string }).type === "kick",
    );
    expect(kicked).toMatchObject({
      type: "kick",
      reason: "Deck rejected: Commander does not use a signature spell slot",
      format: "Commander",
    });
    expect(guest.open).toBe(false);
  });

  it("admits a legal guest deck through the format gate without kicking", async () => {
    // Positive reach-guard for the two assertions below: it proves the guest
    // actually reached `validateGuestDeck` (the gate was called with this
    // deck), so the "not kicked" assertion cannot pass vacuously by the guest
    // never being validated at all.
    mockEvaluateDeckFormatGate.mockResolvedValueOnce({ compatible: true, reasons: [] });
    const { adapter, emitConnection } = makeHost(2, 5_000, commanderConfig());
    await adapter.initialize();

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: {
        player: {
          main_deck: ["Plains"],
          sideboard: [],
          commander: ["Legal Commander"],
          companion: [],
          signature_spell: [],
        },
      },
    });
    await flushPromises(20);

    // The gate — NOT the shared UI-hint function — is what ran.
    expect(mockEvaluateDeckFormatGate).toHaveBeenCalledWith({
      attraction_deck: [],
      contraption_deck: [],
      sticker_sheets: [],
      main_deck: ["Plains"],
      sideboard: [],
      commander: ["Legal Commander"],
      companion: [],
      signature_spell: [],
      selected_format: "Commander",
    });
    expect(mockCheckDeckCompatibility).not.toHaveBeenCalled();

    const messages = await guest.getSentMessages();
    expect(messages.some((message) => (message as { type?: string }).type === "kick")).toBe(false);
    expect(guest.open).toBe(true);
    expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual([
      "HostHuman",
      "JoinedHuman",
    ]);
  });

  // ── Printings-sidecar resource bound at admission (phase 2, A3/D8) ────────
  // The ENGINE decides (`admitDeckPrintings`, mocked here); these tests pin
  // the adapter's routing of the verdict: where it sits relative to storing,
  // persisting, the native attach and the start, and that it fails closed.

  /** What a client would put in a guest deck's `printings` (two entries). */
  const GUEST_PRINTINGS = [
    { section: "main_deck", name: "Plains", count: 1, printing: { set_code: "M21", collector_number: "1" } },
    { section: "main_deck", name: "Island", count: 2, printing: { set_code: "M21", collector_number: "2" } },
  ];

  const sentTypes = (messages: unknown[]) => messages.map((message) => (message as { type?: string }).type);

  it("refuses an abusive guest sidecar through the engine before the seat is taken or the game starts", async () => {
    mocks.admitDeckPrintings.mockRejectedValueOnce(
      new Error("printings must contain at most 2048 entries"),
    );
    // No format configured: the bound is not a format rule, unlike `validateGuestDeck`.
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [], printings: GUEST_PRINTINGS } },
    });
    await flushPromises(20);

    // Reach guard: the engine was asked about the guest's own sidecar (after the
    // fake connection's wire round trip), so the refusal below is its verdict.
    expect(mocks.admitDeckPrintings).toHaveBeenCalledTimes(1);
    expect(mocks.admitDeckPrintings).toHaveBeenCalledWith(GUEST_PRINTINGS);

    expect(await guest.getSentMessages()).toContainEqual(
      expect.objectContaining({
        type: "kick",
        reason: "Deck rejected: printings must contain at most 2048 entries",
      }),
    );
    expect(guest.open).toBe(false);
    expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual([
      "HostHuman",
      "WaitingHuman",
    ]);
    expect(mockInitializeHostGame).not.toHaveBeenCalled();
    adapter.dispose();
  });

  it("admits a guest whose sidecar is in bounds, and one with no sidecar", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();

    const withSidecar = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [], printings: GUEST_PRINTINGS } },
    });
    await flushPromises(20);
    const withoutSidecar = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Island"], sideboard: [] } },
    });
    await flushPromises(20);

    // Reach guards: the engine was asked about each guest, with exactly what each sent.
    expect(mocks.admitDeckPrintings.mock.calls).toEqual([[GUEST_PRINTINGS], [undefined]]);
    for (const guest of [withSidecar, withoutSidecar]) {
      expect(sentTypes(await guest.getSentMessages())).not.toContain("kick");
      expect(guest.open).toBe(true);
    }
    expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual([
      "HostHuman",
      "JoinedHuman",
      "JoinedHuman",
    ]);
    adapter.dispose();
  });

  it("admits a guest's submitted finish before retaining the deck used at start", async () => {
    const { adapter, emitConnection } = makeHost(2);
    const row: DeckPrinting = {
      section: "main_deck", name: "Eternal Witness", count: 1,
      printing: { set_code: "cmm", collector_number: "286", finish: { foil: "future-treatment" } },
    };
    const admitted = { ...row, printing: { ...row.printing, finish: { foil: "standard" } } };
    mocks.admitDeckPrintings.mockResolvedValueOnce([admitted]);
    try {
      await adapter.initialize();
      await joinGuest(emitConnection, {
        type: "guest_deck", wireProtocolVersion: WIRE_PROTOCOL_VERSION,
        deckData: { player: { main_deck: [row.name], sideboard: [], printings: [row] } },
      });
      await flushPromises(20);
      expect(mocks.admitDeckPrintings).toHaveBeenCalledWith([row]);
      await adapter.initializeGame();
      const [outgoing] = mockInitializeHostGame.mock.calls[0] as unknown as [unknown];
      expect(outgoing).toMatchObject({
        opponent: { main_deck: [row.name], printings: [admitted] },
      });
    } finally {
      adapter.dispose();
    }
  });

  it.each([
    ["WASM", undefined], ["WASM", "Future"], ["native", undefined], ["native", "Future"],
  ] as const)("V11 %s host preserves owner choices beside guest sleeve %s", async (transport, otherDesign) => {
    const catalog: PrintingEntry[] = ["aaa", "ccc"].map((set, index) => ({
      id: set, set, set_name: set, collector_number: index === 0 ? "001" : "003",
      released_at: "2000-01-01", border_color: "black", frame_effects: [], full_art: false, faces: [],
    }));
    ownerArt.face.mockImplementation(async () => ({ scryfall_oracle_id: "island-oracle" }));
    ownerArt.printings.mockResolvedValue(catalog);
    const original = usePreferencesStore.getState();
    usePreferencesStore.setState({ artChain: [], artOverrides: {
      "island-oracle": { scryfallId: "ccc", setCode: "ccc", collectorNumber: "003" },
    } });
    const sleeve = { type: "Pattern", pattern: "Slash", color: "#763137" } as const;
    const guest = await submitDeckList({ main_deck: ["Island"], sideboard: [], sleeve });
    expect(guest.printings).toEqual([{ section: "main_deck", name: "Island", count: 1,
      printing: { set_code: "ccc", collector_number: "003" } }]);
    usePreferencesStore.setState({ artOverrides: {} });
    const ownerless = await submitDeckList({ main_deck: ["Island"], sideboard: [] });
    expect(ownerless).not.toHaveProperty("printings");
    usePreferencesStore.setState({ artOverrides: {
      "island-oracle": { scryfallId: "aaa", setCode: "aaa", collectorNumber: "001" },
    } });
    const player = await submitDeckList({ main_deck: ["Island"], sideboard: [] });
    expect(player.printings).toEqual([{ section: "main_deck", name: "Island", count: 1,
      printing: { set_code: "aaa", collector_number: "001" } }]);
    ownerArt.face.mockClear();
    ownerArt.printings.mockClear();
    mocks.admitDeckPrintings.mockClear();
    const { peer, onGuestConnected, emitConnection } = createFakePeer();
    nativeWebSocketMocks.real = transport === "native";
    const adapter = new P2PHostAdapter(
      { player, opponent: { main_deck: [], sideboard: [] }, ai_decks: [] },
      peer as unknown as Peer, onGuestConnected, 3, undefined, undefined, 5_000, undefined, true,
      undefined, undefined, transport === "native" ? {} : undefined,
    );
    const attach = async (pid: number) => {
      await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(pid + 1));
      const socket = AuditSocket.sockets[pid];
      await flushPromises(20);
      socket.frame("ServerHello", { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full" });
      await vi.waitFor(() => expect(socket.sent.length).toBeGreaterThan(0));
      socket.frame("SessionAttached", { game_code: "ART", player_id: pid, player_token: `art-${pid}`, full_key: { game_code: "ART", generation: 1 } });
      for (const active of AuditSocket.sockets) active.frame("PlayerSlotsUpdate", { slots: [], full_key: { game_code: "ART", generation: 1 } });
    };
    try {
      const init = adapter.initialize();
      if (transport === "native") await attach(0);
      await init;
      mocks.decodeDeckSleeve.mockResolvedValueOnce(sleeve);
      mocks.decodeDeckSleeve.mockResolvedValueOnce(undefined);
      const first = joinGuest(emitConnection, { type: "guest_deck", deckData: { player: guest } });
      if (transport === "native") await attach(1);
      await first;
      const second = joinGuest(emitConnection, { type: "guest_deck", deckData: {
        player: otherDesign ? { ...ownerless, sleeve: { type: "Pattern", pattern: otherDesign, color: "#171e2a" } } : ownerless,
      } });
      if (transport === "native") await attach(2);
      await second;
      await flushPromises(30);
      if (transport === "WASM") {
        await adapter.initializeGame();
        const [outgoing] = mockInitializeHostGame.mock.calls[0] as unknown as [{
          player: SubmissionDeck; opponent: SubmissionDeck; ai_decks: SubmissionDeck[];
        }];
        expect(outgoing.player).toEqual(player);
        expect(outgoing.opponent).toEqual(guest);
        expect(outgoing.ai_decks[0]).toEqual({ ...ownerless, printings: [] });
      } else {
        expect(AuditSocket.sockets[0].sent).toContainEqual(expect.objectContaining({
          type: "CreateGameWithSettings", data: expect.objectContaining({ deck: player }),
        }));
        expect(AuditSocket.sockets[1].sent).toContainEqual(expect.objectContaining({
          type: "JoinGameWithPassword", data: expect.objectContaining({ deck: guest }),
        }));
        expect(AuditSocket.sockets[2].sent).toContainEqual(expect.objectContaining({
          type: "JoinGameWithPassword", data: expect.objectContaining({ deck: { ...ownerless, printings: [] } }),
        }));
      }
      expect(mocks.admitDeckPrintings.mock.calls).toEqual([[guest.printings], [undefined]]);
      expect(mocks.decodeDeckSleeve.mock.calls).toEqual(otherDesign
        ? [[sleeve], [{ type: "Pattern", pattern: otherDesign, color: "#171e2a" }]]
        : [[sleeve]]);
      expect(ownerArt.face).not.toHaveBeenCalled();
      expect(ownerArt.printings).not.toHaveBeenCalled();
    } finally {
      adapter.dispose();
      usePreferencesStore.setState({ artChain: original.artChain, artOverrides: original.artOverrides });
    }
  });

  it("kicks a guest when the engine decoder is unavailable", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    mocks.decodeDeckSleeve.mockRejectedValueOnce(new Error("decoder unavailable"));
    const sleeve = { type: "Pattern", pattern: "Panel", color: "#171e2a" };
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [], sleeve } },
    });
    await vi.waitFor(async () => {
      expect(await guest.getSentMessages()).toContainEqual(expect.objectContaining({ type: "kick" }));
    });
    expect(mocks.decodeDeckSleeve).toHaveBeenCalledWith(sleeve);
    expect(mockInitializeHostGame).not.toHaveBeenCalled();
    adapter.dispose();
  });

  it("fails closed: a failing sidecar check kicks the guest instead of admitting it unchecked", async () => {
    mocks.admitDeckPrintings.mockRejectedValueOnce("engine worker unavailable");
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    await flushPromises(20);

    expect(mocks.admitDeckPrintings).toHaveBeenCalledTimes(1);
    expect(await guest.getSentMessages()).toContainEqual(
      expect.objectContaining({
        type: "kick",
        reason: "Deck rejected: engine worker unavailable",
      }),
    );
    expect(guest.open).toBe(false);
    expect(adapter.getPlayerSlots()[1]?.kind.type).toBe("WaitingHuman");
    adapter.dispose();
  });

  it("checks a guest sidecar before any native attach, so a native refusal cannot fall back to an unchecked admission", async () => {
    const { adapter, emitConnection } = makeNativeHost();
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT);
    mocks.admitDeckPrintings.mockRejectedValueOnce(
      new Error("printings must contain at most 2048 entries"),
    );
    await adapter.initialize();
    // Reach guard: only the host's own attach has happened.
    expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(1);

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [], printings: GUEST_PRINTINGS } },
    });
    await flushPromises(20);

    expect(mocks.admitDeckPrintings).toHaveBeenCalledWith(GUEST_PRINTINGS);
    // No native "join" was constructed for the refused guest.
    expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(1);
    expect(await guest.getSentMessages()).toContainEqual(
      expect.objectContaining({
        type: "kick",
        reason: "Deck rejected: printings must contain at most 2048 entries",
      }),
    );
    expect(guest.open).toBe(false);
    expect(adapter.getPlayerSlots()[1]?.kind.type).toBe("WaitingHuman");
    adapter.dispose();
  });

  describe("admission await re-checks host authority and connection closure", () => {
    /**
     * A native host whose guest-sidecar check is parked on `check`, with the guest's
     * `guest_deck` already inside that await (the check mock has been called once),
     * so an event that lands next lands inside the admission await and not before
     * the existing pre-check, which would pass vacuously.
     */
    async function parkedAdmission() {
      const { adapter, emitConnection } = makeNativeHost(2, { gameId: "native-game", roomCode: "ABCDE" });
      nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
      nativeWebSocketMocks.initializePregame
        .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
        .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
      await adapter.initialize();
      const check = deferred<typeof GUEST_PRINTINGS>();
      mocks.admitDeckPrintings.mockImplementationOnce(() => check.promise);
      persistenceMocks.saveP2PHostSession.mockClear();
      const guest = await joinGuest(emitConnection, {
        type: "guest_deck",
        deckData: { player: { main_deck: ["Plains"], sideboard: [], printings: GUEST_PRINTINGS } },
      });
      await vi.waitFor(() => expect(mocks.admitDeckPrintings).toHaveBeenCalledTimes(1));
      const host = adapter as unknown as {
        authority: { sessionKey: string };
        guestSessions: Map<number, unknown>;
        guestDecks: Map<number, unknown>;
      };
      return { adapter, guest, check, host };
    }

    it("attaches and adopts the guest once the check settles with neither event", async () => {
      const { adapter, guest, check, host } = await parkedAdmission();
      // Nothing is attached, seated or persisted while the check is parked.
      expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(1);
      expect(host.guestSessions.has(1)).toBe(false);

      const admitted = GUEST_PRINTINGS.slice(0, 1);
      check.resolve(admitted);
      await flushPromises(20);

      // Reach guard for the negatives below: the native attach and adoption run once
      // the await settles.
      expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(2);
      expect(host.guestSessions.has(1)).toBe(true);
      expect(host.guestDecks.get(1)).toMatchObject({ printings: admitted });
      const { WebSocketAdapter } = await import("../ws-adapter");
      expect(vi.mocked(WebSocketAdapter).mock.calls.at(-1)?.[2]).toMatchObject({ printings: admitted });
      expect(sentTypes(await guest.getSentMessages())).not.toContain("kick");
      adapter.dispose();
    });

    for (const verdict of ["admitting", "refusing"] as const) {
      it(`does not attach a stale host's guest when the lease is replaced during the ${verdict} check`, async () => {
        const { adapter, guest, check, host } = await parkedAdmission();

        claimP2PHostLease(host.authority.sessionKey);
        if (verdict === "admitting") check.resolve(GUEST_PRINTINGS);
        else check.reject(new Error("printings must contain at most 2048 entries"));
        await flushPromises(20);

        expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(1);
        const messages = await guest.getSentMessages();
        expect(messages).toContainEqual({ type: "reconnect_rejected", reason: "Host session superseded" });
        expect(sentTypes(messages)).not.toContain("kick");
        expect(host.guestSessions.has(1)).toBe(false);
        expect(host.guestDecks.has(1)).toBe(false);
        adapter.dispose();
      });

      it(`neither attaches nor persists a guest that disconnected during the ${verdict} check`, async () => {
        const { adapter, guest, check, host } = await parkedAdmission();

        guest.simulateClose();
        if (verdict === "admitting") check.resolve(GUEST_PRINTINGS);
        else check.reject(new Error("printings must contain at most 2048 entries"));
        await flushPromises(20);

        // Nothing was attached, so nothing is released.
        expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(1);
        expect(nativeWebSocketMocks.sendSeatMutation).not.toHaveBeenCalled();
        expect(host.guestSessions.has(1)).toBe(false);
        expect(host.guestDecks.has(1)).toBe(false);
        expect(persistenceMocks.saveP2PHostSession).not.toHaveBeenCalled();
        adapter.dispose();
      });
    }
  });

  /**
   * CR 903.13f(3): `commander_draft_partner_grant` computes the Commander
   * Masters partner grant from the request's `draft_set_codes`. This gate KICKS
   * a guest whose deck fails it, so a request that omits the field rejects a
   * rules-legal two-commander deck and evicts the player.
   *
   * This asserts the REQUEST only, and is named for that. It cannot assert
   * ADMISSION of a partner-granted deck: the wasm is mocked in this suite, so
   * `commander_draft_partner_grant` never runs and the verdict here is
   * whatever the mock was told to return.
   *
   */
  it("sends the host's draft set codes on the guest deck gate request", async () => {
    mockEvaluateDeckFormatGate.mockResolvedValueOnce({ compatible: true, reasons: [] });
    const { peer, onGuestConnected, emitConnection } = createFakePeer();
    const adapter = new P2PHostAdapter(
      {
        player: { main_deck: ["Mountain"], sideboard: [], commander: ["Human Legend"] },
        opponent: { main_deck: ["Forest"], sideboard: [] },
        ai_decks: [],
        draft_set_codes: ["CMM"],
      },
      peer as unknown as Peer,
      onGuestConnected,
      2,
      commanderDraftConfig(),
    );
    await adapter.initialize();

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: {
        player: {
          main_deck: ["Plains"],
          sideboard: [],
          commander: ["Mono Red Legend", "Mono Blue Legend"],
          attraction_deck: ["Clown Extruder"],
          contraption_deck: ["Arms Depot"],
          sticker_sheets: ["Playable Delusionary Hydra"],
          companion: [],
          signature_spell: [],
        },
      },
    });
    await flushPromises(20);

    expect(mockEvaluateDeckFormatGate).toHaveBeenCalledWith({
      main_deck: ["Plains"],
      sideboard: [],
      commander: ["Mono Red Legend", "Mono Blue Legend"],
      companion: [],
      signature_spell: [],
      attraction_deck: ["Clown Extruder"],
      contraption_deck: ["Arms Depot"],
      sticker_sheets: ["Playable Delusionary Hydra"],
      selected_format: "CommanderDraft",
      draft_set_codes: ["CMM"],
      min_deck_size: 60,
    });
    // Reach guard: the guest survived the gate, so the assertion above read a
    // real request rather than one built on a path that then kicked.
    expect(guest.open).toBe(true);
  });

  it("kicks a guest whose deck is for a Custom format the engine cannot evaluate", async () => {
    // THE regression this whole split exists for. The shared
    // `checkDeckCompatibility` deliberately answers "no opinion"
    // (`selected_format_compatible: null`) for a Custom format, which the old
    // `=== false` kick test would have read as "not illegal" — silently
    // admitting every Custom-format guest deck. The dedicated gate returns a
    // definite `false` instead, so the guest is kicked.
    mockEvaluateDeckFormatGate.mockResolvedValueOnce({
      compatible: false,
      reasons: ["Custom format deck-compatibility checks are not yet supported."],
    });
    const { adapter, emitConnection } = makeHost(2, 5_000, customFormatConfig());
    await adapter.initialize();

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: {
        player: { main_deck: ["Plains"], sideboard: [] },
      },
    });
    await flushPromises(20);

    expect(mockEvaluateDeckFormatGate).toHaveBeenCalledWith({
      attraction_deck: [],
      contraption_deck: [],
      sticker_sheets: [],
      main_deck: ["Plains"],
      sideboard: [],
      commander: [],
      companion: [],
      signature_spell: [],
      min_deck_size: 60,
      selected_format: "Custom:0",
    });
    expect(mockCheckDeckCompatibility).not.toHaveBeenCalled();

    const kicked = (await guest.getSentMessages()).find(
      (message) =>
        typeof message === "object"
        && message !== null
        && (message as { type: string }).type === "kick",
    );
    expect(kicked).toMatchObject({
      type: "kick",
      reason: "Deck rejected: Custom format deck-compatibility checks are not yet supported.",
      format: "Custom:0",
    });
    // Session closed and the seat reverted to waiting.
    expect(guest.open).toBe(false);
    expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual([
      "HostHuman",
      "WaitingHuman",
    ]);
    expect(mockInitializeHostGame).not.toHaveBeenCalled();
  });

  // CR 100.2b + CR 702.139b: a draft match is hosted under its Cube's own
  // minimum deck size, and the guest's companion is judged against that.
  it("gates a guest deck against the room's own minimum deck size", async () => {
    mockEvaluateDeckFormatGate.mockResolvedValueOnce({ compatible: true, reasons: [] });
    const { adapter, emitConnection } = makeHost(2, 5_000, {
      ...customFormatConfig(),
      format: "Limited",
      deck_size: { type: "Minimum", data: 50 },
    });
    await adapter.initialize();

    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: {
        player: { main_deck: ["Plains"], sideboard: [], companion: ["Yorion, Sky Nomad"] },
      },
    });
    await flushPromises(20);

    expect(mockEvaluateDeckFormatGate).toHaveBeenCalledWith(
      expect.objectContaining({
        companion: ["Yorion, Sky Nomad"],
        min_deck_size: 50,
        selected_format: "Limited",
      }),
    );
  });

  it("projects team metadata from wire SeatView into player slots", () => {
    const slots = playerSlotsFromSeatView({
      seats: [
        { type: "HostHuman" },
        { type: "JoinedHuman" },
        { type: "WaitingHuman" },
        { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } },
      ],
      format: twoHeadedGiantConfig(),
      teamInfo: [
        { teamIndex: 0, positionInTeam: 0 },
        { teamIndex: 0, positionInTeam: 1 },
        { teamIndex: 1, positionInTeam: 0 },
        { teamIndex: 1, positionInTeam: 1 },
      ],
      isFull: false,
      gameStarted: false,
    });

    expect(slots.map((slot) => slot.teamInfo?.teamIndex)).toEqual([0, 0, 1, 1]);
    expect(slots.map((slot) => slot.teamInfo?.positionInTeam)).toEqual([0, 1, 0, 1]);
  });

  it("uses the Rust-projected host-local SeatView for team metadata", async () => {
    const { adapter } = makeHost(4, 5_000, twoHeadedGiantConfig());
    await adapter.initialize();

    const slots = adapter.getPlayerSlots();

    expect(mockProjectSeatView).toHaveBeenCalled();
    expect(slots.map((slot) => slot.teamInfo?.teamIndex)).toEqual([0, 0, 1, 1]);
    expect(slots.map((slot) => slot.teamInfo?.positionInTeam)).toEqual([0, 1, 0, 1]);
  });

  it("serializes host-local SeatView projections for overlapping guest joins", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    const baselineCalls = mockProjectSeatView.mock.calls.length;
    const firstProjection = deferred<ReturnType<typeof projectSeatViewFromState>>();
    const secondProjection = deferred<ReturnType<typeof projectSeatViewFromState>>();
    let firstStateJson = "";
    let secondStateJson = "";
    mockProjectSeatView
      .mockImplementationOnce(async (stateJson: string) => {
        firstStateJson = stateJson;
        return firstProjection.promise;
      })
      .mockImplementationOnce(async (stateJson: string) => {
        secondStateJson = stateJson;
        return secondProjection.promise;
      });

    const firstJoin = joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    const secondJoin = joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Swamp"], sideboard: [] } },
    });
    await Promise.all([firstJoin, secondJoin]);
    await flushPromises();

    expect(mockProjectSeatView).toHaveBeenCalledTimes(baselineCalls + 1);

    firstProjection.resolve(projectSeatViewFromState(firstStateJson));
    await flushPromises(20);

    expect(mockProjectSeatView).toHaveBeenCalledTimes(baselineCalls + 2);

    secondProjection.resolve(projectSeatViewFromState(secondStateJson));
    await flushPromises();

    expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual([
      "HostHuman",
      "JoinedHuman",
      "JoinedHuman",
    ]);
  });

  it("ignores a queued guest join if that session disconnected before registration", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    const baselineCalls = mockProjectSeatView.mock.calls.length;
    const firstProjection = deferred<ReturnType<typeof projectSeatViewFromState>>();
    let firstStateJson = "";
    mockProjectSeatView.mockImplementationOnce(async (stateJson: string) => {
      firstStateJson = stateJson;
      return firstProjection.promise;
    });

    const firstJoin = joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    const secondConn = new FakeOpenableConnection();
    emitConnection(secondConn as unknown as DataConnection);
    secondConn.fireOpen();
    const secondJoin = secondConn.simulateData({
      type: "guest_deck",
      deckData: { player: { main_deck: ["Swamp"], sideboard: [] } },
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    });
    // The first join reaches its seat projection only after the engine's sidecar
    // check settles, so wait for it rather than for a fixed number of microtasks.
    await vi.waitFor(() => expect(firstStateJson).not.toBe(""));
    await flushPromises();

    secondConn.simulateClose();
    firstProjection.resolve(projectSeatViewFromState(firstStateJson));
    await firstJoin;
    await secondJoin;
    await flushPromises();

    expect(mockProjectSeatView).toHaveBeenCalledTimes(baselineCalls + 1);
    expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual([
      "HostHuman",
      "JoinedHuman",
      "WaitingHuman",
    ]);
  });

  it("queues buffered guest joins until WASM initialization can project SeatView", async () => {
    const initialize = deferred<undefined>();
    mockInitialize.mockImplementationOnce(() => initialize.promise);
    const { adapter, emitConnection } = makeHost(2);
    const initializeHost = adapter.initialize();
    const guestJoin = joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    await flushPromises();

    expect(mockProjectSeatView).not.toHaveBeenCalled();

    initialize.resolve(undefined);
    await initializeHost;
    await guestJoin;
    await flushPromises();

    expect(mockProjectSeatView).toHaveBeenCalled();
    expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual([
      "HostHuman",
      "JoinedHuman",
    ]);
  });

  it("drives AI seats through simultaneous mulligan prompts", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: {
          type: "Ai",
          data: { difficulty: "Medium", deck: { type: "Random" } },
        },
      },
    });

    mockGetState
      .mockResolvedValueOnce({
        waiting_for: {
          type: "MulliganDecision",
          data: {
            pending: [
              { player: 0, mulligan_count: 0, phase: { type: "Declare" } },
              { player: 1, mulligan_count: 0, phase: { type: "Declare" } },
            ],
            free_first_mulligan: false,
          },
        },
      })
      .mockResolvedValueOnce({
        waiting_for: { type: "Priority", data: { player: 0 } },
      })
      .mockResolvedValueOnce({
        waiting_for: { type: "Priority", data: { player: 0 } },
      });
    mockGetAiActionProposal.mockResolvedValueOnce({
      token: "proposal-mulligan",
      semanticOwner: 1,
      actor: 1,
      action: { type: "MulliganDecision", data: { choice: { type: "Keep" } } },
    });

    await adapter.initializeGame();

    expect(mockGetAiActionProposal).toHaveBeenCalledWith("Medium", 1);
    expect(mocks.submitAiActionProposal).toHaveBeenCalledWith(expect.objectContaining({
      token: "proposal-mulligan",
    }));
  });

  describe("a browser host that runs the AI before answering its own seat", () => {
    const aiSeat = {
      type: "SetKind",
      data: { seatIndex: 1, kind: { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } } },
    } as const;

    async function startedHost() {
      const { adapter } = makeHost(2);
      await adapter.initialize();
      await adapter.applySeatMutation(aiSeat as never);
      await adapter.initializeGame();
      (mocks.getAiActionProposal as ReturnType<typeof vi.fn>).mockReset();
      mocks.submitAiActionProposal.mockClear();
      (mocks.getState as ReturnType<typeof vi.fn>).mockReset();
      return adapter;
    }

    /** The AI holds priority until its one proposal is applied, then the host seat does again. */
    function aiHoldsPriorityOnce() {
      let aiActed = false;
      (mocks.getState as ReturnType<typeof vi.fn>).mockImplementation(async () => ({
        ...gameStateFactory.withPlayers(0, 1).onTurn(3).build(),
        waiting_for: { type: "Priority", data: { player: aiActed ? 0 : 1 } },
        priority_player: aiActed ? 0 : 1,
        // Which board this is: the host's own pass leaves the AI to act; the AI's follow-up leaves the host to.
        marker: aiActed ? "ai-follow-up" : "host-pass",
      }));
      mockGetAiActionProposal.mockResolvedValueOnce({
        token: "proposal-follow-up",
        semanticOwner: 1,
        actor: 1,
        action: { type: "PassPriority" },
      });
      (mocks.submitAiActionProposal as ReturnType<typeof vi.fn>).mockImplementationOnce(async () => {
        aiActed = true;
        return { status: "applied", result: { events: [], log_entries: [] } };
      });
    }

    it("marks a submitted action advanced when the AI's follow-up published a board first", async () => {
      const adapter = await startedHost();
      aiHoldsPriorityOnce();
      const result = await adapter.submitAction({ type: "PassPriority" } as never, 0);
      expect(mocks.submitAiActionProposal).toHaveBeenCalledOnce();
      expect(result.delivery).toBe("advanced");
    });

    it("marks a submitted interaction advanced when the AI's follow-up published a board first", async () => {
      const adapter = await startedHost();
      aiHoldsPriorityOnce();
      const result = await adapter.submitInteraction({} as never, 0);
      expect(mocks.submitAiActionProposal).toHaveBeenCalledOnce();
      expect(result.delivery).toBe("advanced");
    });

    it("through dispatch reads and accepts the AI's board, and reports the host's pass as superseded by it", async () => {
      const adapter = await startedHost();
      aiHoldsPriorityOnce();
      useGameStore.setState({
        adapter, gameMode: "p2p-host", gameId: null, gameSessionGeneration: 1, lastCommittedSeq: 0,
        // A remote-authority game submits its pass as the engine's bound interaction.
        gameState: {
          ...gameStateFactory.withPlayers(0, 1).onTurn(3).build(),
          waiting_for: { type: "Priority", data: { player: 0 } },
          marker: "before",
          derived: { pass_submission: { interactionId: "host-pass", response: { type: "choose", data: { choiceId: "pass" } } } },
        } as never,
        waitingFor: { type: "Priority", data: { player: 0 } },
      });
      const outcome = await dispatchActionWithOutcome({ type: "PassPriority" }, 0);
      expect(outcome).toEqual({ status: "superseded", cause: "later-board" });
      expect(mocks.submitAiActionProposal).toHaveBeenCalledOnce();
      expect(mocks.submitInteraction).toHaveBeenCalledOnce();
      // The board the store accepted is the AI's, not the host pass's.
      expect((useGameStore.getState().gameState as unknown as { marker: string }).marker).toBe("ai-follow-up");
    });

    it("reports an AI seat's due loop-recording key under Tournament while the host holds priority", async () => {
      const adapter = await startedHost();
      mockGetState.mockResolvedValue({
        ...gameStateFactory.withPlayers(0, 1).onTurn(3).build(),
        waiting_for: { type: "Priority", data: { player: 0 } },
        priority_player: 0,
        loop_detection: { type: "Tournament" },
      });
      const key = {
        token: "proposal-key",
        semanticOwner: 1,
        actor: 1,
        action: { type: "SetLoopRecordingKey", data: { key: "Released" } },
      };
      (mocks.getAiLoopKeyProposal as ReturnType<typeof vi.fn>)
        .mockReset()
        .mockResolvedValueOnce(key)
        .mockResolvedValue(null);

      const result = await adapter.submitAction({ type: "PassPriority" } as never, 0);

      expect(mocks.getAiLoopKeyProposal).toHaveBeenCalledWith([1]);
      expect(mocks.submitAiActionProposal).toHaveBeenCalledExactlyOnceWith(key);
      expect(mocks.getAiActionProposal).not.toHaveBeenCalled();
      expect(result.delivery).toBe("advanced");
    });

    it.each(["disposed", "live"] as const)("submits an AI key proposal read before the host was %s only while it is live", async (fate) => {
      const adapter = await startedHost();
      mockGetState.mockResolvedValue({
        ...gameStateFactory.withPlayers(0, 1).onTurn(3).build(),
        waiting_for: { type: "Priority", data: { player: 0 } },
        priority_player: 0,
        loop_detection: { type: "Tournament" },
      });
      const key = {
        token: "proposal-key",
        semanticOwner: 1,
        actor: 1,
        action: { type: "SetLoopRecordingKey", data: { key: "Released" } },
      };
      let answer!: (proposal: unknown) => void;
      (mocks.getAiLoopKeyProposal as ReturnType<typeof vi.fn>)
        .mockReset()
        .mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }))
        .mockResolvedValue(null);
      try {
        const submitted = adapter.submitAction({ type: "PassPriority" } as never, 0).catch(() => undefined);
        await vi.waitFor(() => expect(mocks.getAiLoopKeyProposal).toHaveBeenCalledOnce());
        if (fate === "disposed") adapter.dispose();
        answer(key);
        await submitted;

        expect(mocks.submitAiActionProposal.mock.calls).toEqual(fate === "disposed" ? [] : [[key]]);
      } finally {
        (mocks.getAiLoopKeyProposal as ReturnType<typeof vi.fn>).mockReset().mockResolvedValue(null);
        adapter.dispose();
      }
    });

    it("leaves the result plain when the AI had nothing to add", async () => {
      const adapter = await startedHost();
      mockGetState.mockResolvedValue({ waiting_for: { type: "Priority", data: { player: 0 } } });
      const action = await adapter.submitAction({ type: "PassPriority" } as never, 0);
      const interaction = await adapter.submitInteraction({} as never, 0);
      expect(mocks.submitAiActionProposal).not.toHaveBeenCalled();
      expect(action.delivery).toBeUndefined();
      expect(interaction.delivery).toBeUndefined();
    });
  });

  it("bounds repeated stale AI proposals", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: {
          type: "Ai",
          data: { difficulty: "Medium", deck: { type: "Random" } },
        },
      },
    });

    mockGetState.mockResolvedValue({
      waiting_for: { type: "Priority", data: { player: 1 } },
      priority_player: 1,
    });
    mockGetAiActionProposal.mockResolvedValue({
      token: "proposal-stale",
      semanticOwner: 1,
      actor: 1,
      action: { type: "PassPriority" },
    });
    mockSubmitAiActionProposal.mockResolvedValue({
      status: "stale",
      reason: "decision_changed_or_action_outside_issued_bounds",
    });

    await expect(adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_ERROR",
    });
    expect(mocks.submitAiActionProposal).toHaveBeenCalledTimes(4);
  });

  it("keeps the host AI loop silent when the host controls an AI seat's turn", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: {
          type: "Ai",
          data: { difficulty: "Medium", deck: { type: "Random" } },
        },
      },
    });

    mockGetState.mockResolvedValueOnce({
      waiting_for: { type: "Priority", data: { player: 1 } },
      priority_player: 0,
    });

    await adapter.initializeGame();

    expect(mockGetAiActionProposal).not.toHaveBeenCalled();
    expect(mockSubmitAction).not.toHaveBeenCalled();
  });

  it("drives the AI submitter when an AI controls the host's turn", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: {
          type: "Ai",
          data: { difficulty: "Medium", deck: { type: "Random" } },
        },
      },
    });

    mockGetState
      .mockResolvedValueOnce({
        waiting_for: { type: "Priority", data: { player: 0 } },
        priority_player: 1,
      })
      .mockResolvedValueOnce({
        waiting_for: { type: "Priority", data: { player: 0 } },
        priority_player: 0,
      })
      .mockResolvedValueOnce({
        waiting_for: { type: "Priority", data: { player: 0 } },
        priority_player: 0,
      });
    mockGetAiActionProposal.mockResolvedValueOnce({
      token: "proposal-priority",
      semanticOwner: 0,
      actor: 1,
      action: { type: "PassPriority" },
    });

    await adapter.initializeGame();

    expect(mockGetAiActionProposal).toHaveBeenCalledWith("Medium", 1);
    expect(mocks.submitAiActionProposal).toHaveBeenCalledWith(expect.objectContaining({
      token: "proposal-priority",
    }));
  });

  it("issues unique tokens per guest and includes them in per-seat game_setup", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();

    // Both guests join with their own decks.
    const g1Deck = { player: { main_deck: ["Plains"], sideboard: [] } };
    const g2Deck = { player: { main_deck: ["Swamp"], sideboard: [] } };
    const g1 = await joinGuest(emitConnection, { type: "guest_deck", deckData: g1Deck });
    const g2 = await joinGuest(emitConnection, { type: "guest_deck", deckData: g2Deck });

    await adapter.initializeGame();

    // Find the per-guest game_setup messages.
    const g1Setup = (await g1.getSentMessages()).find(
      (m): m is { type: "game_setup"; assignedPlayerId: number; playerToken: string } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "game_setup",
    );
    const g2Setup = (await g2.getSentMessages()).find(
      (m): m is { type: "game_setup"; assignedPlayerId: number; playerToken: string } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "game_setup",
    );

    expect(g1Setup).toBeDefined();
    expect(g2Setup).toBeDefined();
    expect(g1Setup!.assignedPlayerId).toBe(1);
    expect(g2Setup!.assignedPlayerId).toBe(2);
    // Tokens must be distinct — privacy invariant.
    expect(g1Setup!.playerToken).not.toBe(g2Setup!.playerToken);
  });

  it("rejects an action whose senderPlayerId does not match the session's seat", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const g2 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    // Clear setup-time messages to assert against post-setup state.
    g1.sent.length = 0;
    g2.sent.length = 0;

    // Guest 2 attempts to spoof an action declaring senderPlayerId = 1.
    await g2.simulateData({
      type: "action",
      senderPlayerId: 1, // wrong! session is for seat 2
      action: { type: "PassPriority" },
    });

    // Envelope spoofing is an operational transport fault, not an engine
    // rejection payload.
    const rejected = (await g2.getSentMessages()).find(
      (m) =>
        typeof m === "object" &&
        m !== null &&
        (m as { type: string }).type === "action_failed",
    );
    expect(rejected).toBeDefined();
    // And the spoofed action did NOT reach the engine.
    expect(mockSubmitAction).not.toHaveBeenCalled();
  });

  it.each(resolutionCases)("submits a resolution answer once for %s %j", async (name, action) => {
    const { wait, viewers, chooser } = paymentFrame(name);
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    {
      mocks.getState.mockResolvedValueOnce({
        players: [], objects: {}, waiting_for: structuredClone(wait), derived: structuredClone(viewers[0]),
      } as unknown as Awaited<ReturnType<typeof mocks.getState>>);
      const active = await adapter.getState();
      expect(active.waiting_for).toEqual(wait);

      expect(active.derived?.choice_presentation).toEqual(viewers[0].choice_presentation);
      mocks.getState.mockResolvedValueOnce(active as unknown as Awaited<ReturnType<typeof mocks.getState>>);
      mocks.getLegalActions.mockResolvedValueOnce({
        actions: [], autoPassRecommended: false,
      } as unknown as Awaited<ReturnType<typeof mocks.getLegalActions>>);
      const snapshot = await adapter.getSnapshot();
      expect(snapshot.state.waiting_for).toEqual(wait);
      expect(snapshot.state.derived?.choice_presentation).toEqual(viewers[0].choice_presentation);
      const before = mocks.submitAction.mock.calls.length;
      const interactions = mocks.submitInteraction.mock.calls.length;
      if (chooser === 0) await adapter.submitAction(structuredClone(action), chooser);
      else await guest.simulateData({ type: "action", senderPlayerId: chooser, action: structuredClone(action) });
      expect(mocks.submitAction.mock.calls.slice(before)).toEqual([[action, chooser]]);
      expect(mocks.submitInteraction.mock.calls.slice(interactions)).toEqual([]);
    }
  });

  it.each(actionFrames.flatMap(name => kickerActions.map(action => [name, action] as const)))("forwards each captured declaration once for %s %j", async (name, action) => {
    const { wait, view, interaction } = capturedDeclaration(name);
    const { chooser } = declarationProjection(name);
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    {
      mocks.getState.mockResolvedValueOnce({
        players: [], objects: {}, waiting_for: structuredClone(wait), derived: { choice_presentation: structuredClone(view) },
      } as unknown as Awaited<ReturnType<typeof mocks.getState>>);
      if (interaction) mocks.getLegalActions.mockResolvedValueOnce({
        actions: [], autoPassRecommended: false, viewerInteraction: interaction,
      } as unknown as Awaited<ReturnType<typeof mocks.getLegalActions>>);
      const active = await adapter.getState();
      expect(active.waiting_for).toEqual(wait);
      if (interaction) expect((await adapter.getLegalActions()).viewerInteraction).toEqual(interaction);
      expect(wait.data.player).toBe(name === "CastGuest" ? 1 : 0);
      expect(active.derived?.choice_presentation).toEqual(view);
      mocks.getState.mockResolvedValueOnce(active as unknown as Awaited<ReturnType<typeof mocks.getState>>);
      mocks.getLegalActions.mockResolvedValueOnce({
        actions: [], autoPassRecommended: false, viewerInteraction: interaction,
      } as unknown as Awaited<ReturnType<typeof mocks.getLegalActions>>);
      const snapshot = await adapter.getSnapshot();
      expect(snapshot.state.waiting_for).toEqual(wait);
      expect(snapshot.state.derived?.choice_presentation).toEqual(view);
      if (interaction) expect(snapshot.legalResult.viewerInteraction).toEqual(interaction);
      const before = mocks.submitAction.mock.calls.length;
      const interactions = mocks.submitInteraction.mock.calls.length;
      if (chooser === 0) await adapter.submitAction(structuredClone(action), chooser);
      else await guest.simulateData({ type: "action", senderPlayerId: chooser, action: structuredClone(action) });
      expect(mocks.submitAction.mock.calls.slice(before)).toEqual([[action, chooser]]);
      expect(mocks.submitInteraction.mock.calls.slice(interactions)).toEqual([]);
    }
  });

  it.each([0, 1])("routes kicker declarations and cancellation from seat %i", async (seat) => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    for (const action of kickerActions) {
      if (seat === 0) await adapter.submitAction(action, seat);
      else await guest.simulateData({ type: "action", senderPlayerId: seat, action });
      expect(mocks.submitAction).toHaveBeenLastCalledWith(action, seat);
    }
  });

  it("routes an open guest connection by its current seat after pregame renumbering", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();

    // Seat 1 is removed while the guest occupies seat 2. The real reducer
    // compacts the seat map and moves that same connection to seat 1.
    mocks.applySeatMutation.mockImplementationOnce(async (stateJson: string, mutationJson: string) => {
      const state = JSON.parse(stateJson) as { seats: unknown[]; tokens: string[] };
      const mutation = JSON.parse(mutationJson) as {
        data: { kind: unknown };
      };
      state.seats[1] = mutation.data.kind;
      return {
        state,
        delta: {
          mutatedSeats: [1],
          invalidatedTokens: [],
          removedAi: [],
          newAi: [[1, "Medium", { main_deck: [], sideboard: [], commander: [] }]],
          renumbering: null,
          nowStarted: false,
        },
      } as unknown as Awaited<ReturnType<typeof mocks.applySeatMutation>>;
    });
    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } },
      },
    });

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });

    mocks.applySeatMutation.mockImplementationOnce(async (stateJson: string) => {
      const state = JSON.parse(stateJson) as { seats: unknown[]; tokens: string[] };
      state.seats.splice(1, 1);
      state.tokens.splice(1, 1);
      return {
        state,
        delta: {
          mutatedSeats: [1],
          invalidatedTokens: [],
          removedAi: [1],
          newAi: [],
          renumbering: { removedIndex: 1, remapping: [[2, 1]] },
          nowStarted: false,
        },
      } as unknown as Awaited<ReturnType<typeof mocks.applySeatMutation>>;
    });
    await adapter.applySeatMutation({ type: "Remove", data: { seatIndex: 1 } });
    await adapter.initializeGame();

    mockSubmitAction.mockClear();
    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });

    expect(mockSubmitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 1);
    adapter.dispose();
  });

  it("separates engine rejections from host operational action failures", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    guest.sent.length = 0;

    const rejection = {
      code: "invalid_action" as const,
      disposition: "invalid" as const,
      message: "Engine error: invalid action",
      related_object_ids: [42],
    };
    mockSubmitAction.mockRejectedValueOnce(
      new AdapterError(AdapterErrorCode.ACTION_REJECTED, rejection.message, true, undefined, rejection),
    );
    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    expect(await guest.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "action_rejected",
      rejection,
    }));

    guest.sent.length = 0;
    mockSubmitAction.mockRejectedValueOnce(new Error("engine transport unavailable"));
    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    expect(await guest.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "action_failed",
      message: "engine transport unavailable",
    }));
    adapter.dispose();
  });

  it("fan-outs filtered state per-guest on submitAction", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    mockGetViewerSnapshot.mockClear();
    mockGetViewerTransitionSnapshot.mockClear();

    await adapter.submitAction({ type: "PassPriority" }, 0);

    // One viewer-transition projection per connected guest (host doesn't need
    // one for itself — local state is authoritative).
    expect(mockGetViewerTransitionSnapshot).toHaveBeenCalledTimes(2);
    expect(mockGetViewerTransitionSnapshot).toHaveBeenCalledWith(1, []);
    expect(mockGetViewerTransitionSnapshot).toHaveBeenCalledWith(2, []);
    // The test double delegates its combined projection to the state snapshot,
    // so this also proves each guest gets its own viewer read.
    expect(mockGetViewerSnapshot).toHaveBeenCalledTimes(2);
    expect(mockGetViewerSnapshot).toHaveBeenCalledWith(1);
    expect(mockGetViewerSnapshot).toHaveBeenCalledWith(2);
  });

  it("sends each viewer's projected events on setup and state_update", async () => {
    const rawSetupEvent = { type: "raw-setup-event" } as unknown as GameEvent;
    const rawActionEvent = { type: "raw-action-event" } as unknown as GameEvent;
    const setupEventForGuest1 = { type: "setup-visible-to-1" } as unknown as GameEvent;
    const actionEventForGuest1 = { type: "action-visible-to-1" } as unknown as GameEvent;
    const setupEventsByGuest: Record<number, GameEvent[]> = {
      1: [setupEventForGuest1],
      2: [],
    };
    const actionEventsByGuest: Record<number, GameEvent[]> = {
      1: [actionEventForGuest1],
      2: [],
    };
    (mockInitializeHostGame as unknown as { mockResolvedValueOnce: (value: unknown) => void }).mockResolvedValueOnce({
      events: [rawSetupEvent],
    });
    (mockSubmitAction as unknown as { mockResolvedValueOnce: (value: unknown) => void }).mockResolvedValueOnce({
      events: [rawActionEvent],
      log_entries: [debugLogEntry("projected-action")],
    });
    (mockGetViewerTransitionSnapshot as unknown as {
      mockImplementation: (
        implementation: (pid: number, events: GameEvent[]) => Promise<unknown>,
      ) => void;
    }).mockImplementation(async (pid: number, events: GameEvent[]) => ({
      ...(await mockGetViewerSnapshot(pid)),
      events: events[0] === rawSetupEvent
        ? setupEventsByGuest[pid]
        : actionEventsByGuest[pid],
    }));

    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    const guest1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const guest2 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const setup1 = (await guest1.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "game_setup",
    ) as { events: GameEvent[] } | undefined;
    const setup2 = (await guest2.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "game_setup",
    ) as { events: GameEvent[] } | undefined;
    expect(setup1?.events).toEqual([setupEventForGuest1]);
    expect(setup2?.events).toEqual([]);
    expect(setup1?.events).not.toEqual([rawSetupEvent]);
    expect(setup2?.events).not.toContain(rawSetupEvent);

    guest1.sent.length = 0;
    guest2.sent.length = 0;
    await adapter.submitAction({ type: "PassPriority" }, 0);

    const update1 = (await guest1.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "state_update",
    ) as { events: GameEvent[] } | undefined;
    const update2 = (await guest2.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "state_update",
    ) as { events: GameEvent[] } | undefined;
    expect(update1?.events).toEqual([actionEventForGuest1]);
    expect(update2?.events).toEqual([]);
    expect(update1?.events).not.toEqual([rawActionEvent]);
    expect(update2?.events).not.toContain(rawActionEvent);
    expect(mockGetViewerTransitionSnapshot).toHaveBeenCalledWith(1, [rawSetupEvent]);
    expect(mockGetViewerTransitionSnapshot).toHaveBeenCalledWith(2, [rawSetupEvent]);
    expect(mockGetViewerTransitionSnapshot).toHaveBeenCalledWith(1, [rawActionEvent]);
    expect(mockGetViewerTransitionSnapshot).toHaveBeenCalledWith(2, [rawActionEvent]);
    adapter.dispose();
  });

  it("falls back to a current state-only frame when a state_update projection is overtaken", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    guest.sent.length = 0;

    const stateA = remoteState("transition-a") as GameState & { label: string };
    const stateB = remoteState("transition-b") as GameState & { label: string };
    let viewerState = stateA;
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => ({
      state: { ...viewerState, label: `${viewerState.label}-viewer-${pid}` },
      actions: [],
      autoPassRecommended: false,
    }));

    const eventA = { type: "transition-a" } as unknown as GameEvent;
    const eventB = { type: "transition-b" } as unknown as GameEvent;
    const projectionEntered = deferred<void>();
    const releaseProjection = deferred<void>();
    let projectionCount = 0;
    (mockGetViewerTransitionSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number, events: GameEvent[]) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number, events: GameEvent[]) => {
      const snapshot = await mockGetViewerSnapshot(pid);
      projectionCount += 1;
      if (projectionCount === 1) {
        projectionEntered.resolve();
        await releaseProjection.promise;
      }
      return { ...snapshot, events };
    });

    (mockSubmitAction as unknown as { mockResolvedValueOnce: (value: unknown) => void }).mockResolvedValueOnce({
      events: [eventA],
      log_entries: [debugLogEntry("transition-a")],
    });
    const first = adapter.submitAction({ type: "PassPriority" }, 0);
    await projectionEntered.promise;

    viewerState = stateB;
    (mockSubmitAction as unknown as { mockResolvedValueOnce: (value: unknown) => void }).mockResolvedValueOnce({
      events: [eventB],
      log_entries: [debugLogEntry("transition-b")],
    });
    const second = adapter.submitAction({ type: "PassPriority" }, 0);
    await flushPromises();
    expect(mockSubmitAction).toHaveBeenCalledTimes(2);

    releaseProjection.resolve();
    await Promise.all([first, second]);

    const updates = (await guest.getSentMessages()).filter(
      (message): message is { type: "state_update"; state: GameState; events: GameEvent[]; logEntries?: GameLogEntry[] } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "state_update",
    );
    expect(updates).toHaveLength(2);
    expect(updates[0]).toMatchObject({
      state: { label: "transition-b-viewer-1" },
      events: [],
    });
    expect(updates[0]).not.toHaveProperty("logEntries");
    expect(updates[1]).toMatchObject({
      state: { label: "transition-b-viewer-1" },
      events: [eventB],
      logEntries: [debugLogEntry("transition-b")],
    });
    adapter.dispose();
  });

  it("keeps a later game_setup coherent when an early guest acts during setup fan-out", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    const guest1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const guest2 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });

    const initialState = remoteState("initial") as GameState & { label: string };
    const postActionState = remoteState("post-action") as GameState & { label: string };
    let viewerState = initialState;
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => ({
      state: { ...viewerState, label: `${viewerState.label}-viewer-${pid}` },
      actions: [],
      autoPassRecommended: false,
    }));
    const initialEvent = { type: "initial" } as unknown as GameEvent;
    const actionEvent = { type: "guest-action" } as unknown as GameEvent;
    (mockInitializeHostGame as unknown as { mockResolvedValueOnce: (value: unknown) => void }).mockResolvedValueOnce({
      events: [initialEvent],
    });

    const secondSetupEntered = deferred<void>();
    const releaseSecondSetup = deferred<void>();
    let secondSetupBlocked = false;
    (mockGetViewerTransitionSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number, events: GameEvent[]) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number, events: GameEvent[]) => {
      const snapshot = await mockGetViewerSnapshot(pid);
      if (pid === 2 && !secondSetupBlocked) {
        secondSetupBlocked = true;
        secondSetupEntered.resolve();
        await releaseSecondSetup.promise;
      }
      return { ...snapshot, events };
    });

    const start = adapter.initializeGame();
    await secondSetupEntered.promise;
    const setupFor = async (guest: typeof guest1) => (await guest.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "game_setup",
    );
    // No guest hears of the game until every guest's first view has been read.
    expect(await setupFor(guest1)).toBeUndefined();
    releaseSecondSetup.resolve();
    await vi.waitFor(async () => expect(await setupFor(guest1)).toMatchObject({
      state: { label: "initial-viewer-1" },
      events: [initialEvent],
    }));

    (mockSubmitAction as unknown as { mockResolvedValueOnce: (value: unknown) => void }).mockResolvedValueOnce({
      events: [actionEvent],
      log_entries: [debugLogEntry("guest-action")],
    });
    const guestAction = guest1.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();
    expect(mockSubmitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 1);
    viewerState = postActionState;

    await Promise.all([start, guestAction]);

    const guest2Messages = await guest2.getSentMessages();
    const setupIndex = guest2Messages.findIndex(
      (message) => (message as { type?: string }).type === "game_setup",
    );
    const updateIndex = guest2Messages.findIndex(
      (message) => (message as { type?: string }).type === "state_update",
    );
    expect(setupIndex).toBeGreaterThanOrEqual(0);
    expect(updateIndex).toBeGreaterThan(setupIndex);
    expect(guest2Messages[setupIndex]).toMatchObject({
      state: { label: "initial-viewer-2" },
      events: [initialEvent],
    });
    expect(guest2Messages[setupIndex]).not.toHaveProperty("logEntries");
    expect(guest2Messages[updateIndex]).toMatchObject({
      state: { label: "post-action-viewer-2" },
      events: [actionEvent],
      logEntries: [debugLogEntry("guest-action")],
    });
    adapter.dispose();
  });

  const isStateBearingWithRevision = (m: unknown): m is P2PMessage & { revision: number } =>
    typeof m === "object"
    && m !== null
    && ["game_setup", "state_update", "reconnect_ack"].includes((m as { type: string }).type)
    && typeof (m as { revision?: unknown }).revision === "number";

  // Harness coverage for `FakeOpenableConnection`'s auto-ack. Nothing else in
  // the suite observes it directly, so this test is the only thing standing
  // between a silently-broken fake and every acceptance-semantics test built
  // on top of it.
  it("auto-acks every state-bearing frame the host sends, echoing its authority", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await adapter.submitAction({ type: "PassPriority" }, 0);

    const sent = await guest.getSentMessages();
    const stateBearing = sent.filter(isStateBearingWithRevision);
    // Both a `game_setup` and at least one `state_update` must have flowed,
    // or the ack assertion below would be vacuously satisfiable.
    expect(stateBearing.map((m) => m.type)).toEqual(
      expect.arrayContaining(["game_setup", "state_update"]),
    );
    // One ack per state-bearing frame, in order, carrying that frame's
    // revision and the host's authority stamp verbatim.
    expect(guest.acksSent).toEqual(
      stateBearing.map((m) => ({
        type: "state_ack",
        revision: m.revision,
        authority: m.authority,
      })),
    );

    // The knob silences it: further host state changes provoke no new ack.
    guest.stopAcking();
    const ackCount = guest.acksSent.length;
    const stateBearingCount = stateBearing.length;
    await adapter.submitAction({ type: "PassPriority" }, 0);
    const afterStop = await guest.getSentMessages();
    // Non-vacuity: the host really did send another state-bearing frame that
    // the fake would have acked had the knob not been flipped.
    expect(afterStop.filter(isStateBearingWithRevision).length).toBeGreaterThan(stateBearingCount);
    expect(guest.acksSent).toHaveLength(ackCount);
    adapter.dispose();
  });

  it("keeps a host zero-count debug create out of transition side effects", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    markStarted(adapter);
    const revisionBefore = (adapter as unknown as { authoritativeRevision: number })
      .authoritativeRevision;

    await expect(adapter.submitAction({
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
    }, 0)).resolves.toEqual({ events: [] });

    expect(mockSubmitAction).toHaveBeenCalledOnce();
    expect((adapter as unknown as { authoritativeRevision: number }).authoritativeRevision)
      .toBe(revisionBefore);
    expect(mockGetViewerSnapshot).not.toHaveBeenCalled();
    expect(mockGetState).not.toHaveBeenCalled();
  });

  it("acknowledges a guest zero-count debug create without broadcasting a transition", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    guest.sent.length = 0;
    mockGetViewerSnapshot.mockClear();
    mockGetState.mockClear();
    const revisionBefore = (adapter as unknown as { authoritativeRevision: number })
      .authoritativeRevision;

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      requestId: 49,
      action: {
        type: "Debug",
        data: {
          type: "CreateTokenCopy",
          data: { source_id: 1, owner: 1, nonlegendary: false, count: 0 },
        },
      },
    });

    expect(await guest.getSentMessages()).toEqual([
      expect.objectContaining({ type: "action_noop", requestId: 49 }),
    ]);
    expect((adapter as unknown as { authoritativeRevision: number }).authoritativeRevision)
      .toBe(revisionBefore);
    expect(mockGetViewerSnapshot).not.toHaveBeenCalled();
    expect(mockGetState).not.toHaveBeenCalled();
  });

  it("echoes only to the submitting peer and retains the echo for a lost publication", async () => {
    const { adapter, emitConnection } = makeHost(3);
    try {
      await adapter.initialize();
      const first = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
      const second = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
      await adapter.initializeGame();
      first.sent.length = 0;
      second.sent.length = 0;
      first.stopAcking();
      await first.simulateData({ type: "action", senderPlayerId: 1, requestId: 41, action: { type: "PassPriority" } });
      expect(await first.getSentMessages()).toContainEqual(expect.objectContaining({ type: "state_update", requestId: 41 }));
      expect(await second.getSentMessages()).not.toContainEqual(expect.objectContaining({ requestId: 41 }));
      // A state-only ACK is not proof the command completion was decoded.
      const answer = ((await first.getSentMessages()) as P2PMessage[]).find((frame) => frame.type === "state_update");
      if (answer?.type !== "state_update" || answer.revision === undefined) throw new Error("Missing command answer");
      await first.simulateData({ type: "state_ack", revision: answer.revision, authority: answer.authority });
      first.sent.length = 0;
      await vi.advanceTimersByTimeAsync(5_000);
      expect(await first.getSentMessages()).toContainEqual(expect.objectContaining({ type: "state_update", requestId: 41 }));
      first.resumeAcking();
      await vi.advanceTimersByTimeAsync(5_000);
      await second.simulateData({ type: "action", senderPlayerId: 2, requestId: 42, action: { type: "PassPriority" } });
      const frames = await first.getSentMessages();
      expect(frames[frames.length - 1]).toMatchObject({ type: "state_update" });
      expect(frames[frames.length - 1]).not.toHaveProperty("requestId", 41);
      expect(await second.getSentMessages()).toContainEqual(expect.objectContaining({ type: "state_update", requestId: 42 }));
    } finally {
      adapter.dispose();
    }
  });

  it.each(["action", "interaction"] as const)(
    "drops malformed %s request IDs through the real wire decoder without retaining redelivery",
    async (type) => {
      const { adapter, emitConnection } = makeHost(2);
      const wire = await vi.importActual<typeof Protocol>("../../network/protocol");
      try {
        await adapter.initialize();
        const peer = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
        await adapter.initializeGame();
        peer.sent.length = 0;
        mockSubmitAction.mockClear();
        mocks.submitInteraction.mockClear();
        const payload = type === "action"
          ? { type, senderPlayerId: 1, action: { type: "PassPriority" } }
          : {
              type, senderPlayerId: 1,
              submission: {
                interactionId: "decision",
                response: { type: "choose", data: { choiceId: "pass" } },
              },
            };
        for (const requestId of [{ id: 41 }, [41], null, "41", 0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
          const bytes = await wire.encodeWireMessage({ ...payload, requestId } as unknown as P2PMessage);
          expect(bytes[0]).toBe(0); // Real raw envelope, not the suite's sentinel codec.
          await peer.simulateData(bytes);
        }
        expect(mockSubmitAction).not.toHaveBeenCalled();
        expect(mocks.submitInteraction).not.toHaveBeenCalled();
        expect(await peer.getSentMessages()).toEqual([]);

        // Positive reach guard: the same seated peer and payload are admitted
        // with a scalar ID, answered, and ACKed by the production host handler.
        await peer.simulateData(await wire.encodeWireMessage({
          ...payload, requestId: Number.MAX_SAFE_INTEGER,
        } as unknown as P2PMessage));
        expect(type === "action" ? mockSubmitAction : mocks.submitInteraction).toHaveBeenCalledOnce();
        expect(await peer.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "state_update", requestId: Number.MAX_SAFE_INTEGER,
        }));
        expect(peer.acksSent).toContainEqual(expect.objectContaining({
          type: "state_ack", completedRequestId: Number.MAX_SAFE_INTEGER,
        }));
        peer.sent.length = 0;
        await vi.advanceTimersByTimeAsync(5_000);
        expect(((await peer.getSentMessages()) as P2PMessage[])
          .filter((frame) => frame.type === "state_update" || frame.type === "state_withheld")).toEqual([]);
      } finally {
        adapter.dispose();
      }
    },
  );

  it("recovers a WASM command after losing its reply and first recovery, ACKing only the later state", async () => {
    const { adapter, emitConnection } = makeHost(3);
    const conn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      createFakePeer().peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    try {
      await adapter.initialize();
      const first = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
      const second = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
      await adapter.initializeGame();
      await guest.initialize();
      const setup = ((await first.getSentMessages()) as P2PMessage[]).find((frame) => frame.type === "game_setup");
      expect(setup).toBeDefined();
      await conn.simulateData(setup);
      await guest.initializeGame();
      first.stopAcking();
      first.sent.length = 0;
      second.sent.length = 0;
      const updates: P2PAdapterEvent[] = [];
      guest.onEvent((event) => updates.push(event));
      const pending = guest.submitAction({ type: "PassPriority" }, 1);
      const resolved = vi.fn();
      const rejected = vi.fn();
      void pending.then(resolved, rejected);
      const requestId = await lastRequestId(conn, "action");
      const request = ((await conn.getSentMessages()) as P2PMessage[]).find((frame) =>
        frame.type === "action" && frame.requestId === requestId);
      expect(request).toBeDefined();
      const firstEvents: GameEvent[] = [{ type: "PriorityPassed", data: { player_id: 2 } }];
      const secondEvents: GameEvent[] = [{ type: "PriorityPassed", data: { player_id: 0 } }];
      mockSubmitAction.mockResolvedValueOnce({ events: firstEvents, log_entries: [debugLogEntry("first pass")] } as never);
      await first.simulateData(request);
      expect(await first.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "state_update", requestId, events: firstEvents,
      }));
      expect(await second.getSentMessages()).not.toContainEqual(expect.objectContaining({ requestId }));
      // Drop A's original reply and the first sweep recovery. Exercise the
      // production decoder's seated-guest discard policy without disconnecting.
      first.sent.length = 0;
      await vi.advanceTimersByTimeAsync(5_000);
      expect(await first.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "state_update", requestId,
      }));
      await conn.simulateData(new Uint8Array([0x00]));
      first.sent.length = 0;
      expect(resolved).not.toHaveBeenCalled();
      const logEntries = [debugLogEntry("second pass")];
      mockSubmitAction.mockResolvedValueOnce({ events: secondEvents, log_entries: logEntries } as never);
      await second.simulateData({ type: "action", senderPlayerId: 2, requestId: 42, action: { type: "PassPriority" } });
      expect(mockSubmitAction).toHaveBeenLastCalledWith({ type: "PassPriority" }, 2);
      // At the reviewed head this also drops the separate recovery no-op:
      // only B's state is decodable, and its ACK used to erase A's completion.
      const later = ((await first.getSentMessages()) as P2PMessage[])
        .filter((frame) => frame.type === "state_update");
      expect(later).toHaveLength(1);
      for (const frame of later) await conn.simulateData(frame);
      const laterRevision = later[0].revision;
      const acks = ((await conn.getSentMessages()) as P2PMessage[]).filter((frame) =>
        frame.type === "state_ack" && frame.revision === laterRevision);
      expect(acks).toHaveLength(1);
      for (const ack of acks) await first.simulateData(ack);
      // Duplicate delivery cannot replay B's payload or settle A twice.
      for (const frame of later) await conn.simulateData(frame);
      expect(await guest.getState()).toEqual(later[0].state);
      await vi.waitFor(() => expect(resolved).toHaveBeenCalledOnce());
      expect(resolved).toHaveBeenCalledWith({ events: [], log_entries: [], delivery: "advanced" });
      expect(rejected).not.toHaveBeenCalled();
      expect(updates.filter((event) => event.type === "stateChanged")).toEqual([
        expect.objectContaining({ events: secondEvents, logEntries }),
      ]);
      expect(await second.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "state_update", requestId: 42, events: secondEvents, logEntries,
      }));
      first.sent.length = 0;
      await vi.advanceTimersByTimeAsync(5_000);
      expect(((await first.getSentMessages()) as P2PMessage[])
        .filter((frame) => frame.type === "state_update" || frame.type === "state_withheld")).toEqual([]);
      expect(resolved).toHaveBeenCalledOnce();
      expect(rejected).not.toHaveBeenCalled();
    } finally {
      guest.dispose();
      adapter.dispose();
    }
  });

  it.each(["refusal", "noop"] as const)("does not route a deferred %s to a replacement session reusing the id", async (outcome) => {
    const { adapter, emitConnection } = makeHost(2);
    try {
      await adapter.initialize();
      const original = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
      await adapter.initializeGame();
      const setup = (await original.getSentMessages()).find((message) =>
        typeof message === "object" && message !== null && "type" in message && message.type === "game_setup");
      if (typeof setup !== "object" || setup === null || !("playerToken" in setup) || typeof setup.playerToken !== "string") {
        throw new Error("Missing setup token");
      }
      const engine = deferred<void>();
      mockSubmitAction.mockImplementationOnce(async () => {
        await engine.promise;
        if (outcome === "refusal") throw new Error("refused");
        return { events: [] };
      });
      const action: GameAction = outcome === "refusal" ? { type: "PassPriority" } : {
        type: "Debug", data: { type: "CreateTokenCopy", data: { source_id: 1, owner: 1, nonlegendary: false, count: 0 } },
      };
      const submitting = original.simulateData({ type: "action", senderPlayerId: 1, requestId: 1, action });
      await flushPromises();
      expect(mockSubmitAction).toHaveBeenCalledWith(action, 1);
      // Real transport loss must admit the redial while the old handler is
      // still awaiting the engine; local session.close() would mask the race.
      original.simulateClose();
      const replacement = await joinGuest(emitConnection, { type: "reconnect", playerToken: setup.playerToken });
      await vi.waitFor(async () => expect(await replacement.getSentMessages()).toContainEqual(expect.objectContaining({ type: "reconnect_ack" })));
      engine.resolve();
      await submitting;
      await flushPromises(30);
      expect(await replacement.getSentMessages()).not.toContainEqual(expect.objectContaining({
        type: outcome === "refusal" ? "action_failed" : "action_noop",
      }));
      await replacement.simulateData({ type: "action", senderPlayerId: 1, requestId: 1, action: { type: "PassPriority" } });
      expect(await replacement.getSentMessages()).toContainEqual(expect.objectContaining({ type: "state_update", requestId: 1 }));
    } finally {
      adapter.dispose();
    }
  });

  it.each(["Card", "Token"] as const)(
    "preserves the %s creation kind from the guest action envelope to the host engine",
    async (creationKind) => {
      const { adapter, emitConnection } = makeHost(2);
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, {
        type: "guest_deck",
        deckData: { player: { main_deck: [], sideboard: [] } },
      });
      await adapter.initializeGame();
      mockSubmitAction.mockClear();

      const action: GameAction = {
        type: "Debug",
        data: {
          type: "CreateCard",
          data: {
            card_name: "Lightning Bolt",
            owner: 1,
            zone: "Battlefield",
            run_etb: false,
            nonlegendary: false,
            creation_kind: creationKind,
            count: 1,
          },
        },
      };

      await guest.simulateData({
        type: "action",
        senderPlayerId: 1,
        action,
      });

      expect(mockSubmitAction).toHaveBeenCalledWith(action, 1);
      adapter.dispose();
    },
  );

  it("keeps a Manual land tap's payment mode from the guest's submission to the host engine", async () => {
    // An engine-offered Overflowing Basin tap ("{1}, {T}: Add {G}{U}."),
    // stamped Manual the way the client stamps it.
    const manualLandTap: GameAction = {
      type: "TapLandForMana",
      data: {
        selection: {
          source: { object_id: 9, incarnation: 0 },
          ability_index: 0,
          mana_type: "Green",
          output: { type: "Concrete", data: "Green" },
          atomic_combination: ["Green", "Blue"],
          restrictions: [],
          penalty: "None",
          taps_for_mana: [],
        },
        payment_mode: { type: "Manual" },
      },
    };
    const { adapter, emitConnection } = makeHost(2);
    const conn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      createFakePeer().peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const wire = await vi.importActual<typeof Protocol>("../../network/protocol");
    try {
      await adapter.initialize();
      const seat = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
      await adapter.initializeGame();
      await guest.initialize();
      const setup = ((await seat.getSentMessages()) as P2PMessage[]).find((frame) => frame.type === "game_setup");
      expect(setup).toBeDefined();
      await conn.simulateData(setup);
      await guest.initializeGame();

      // The positive reach guard (PassPriority) and the Manual land tap take
      // the same path: the guest's own submission, its sent frame re-encoded
      // by the real wire codec, and the production host handler.
      let after = 0;
      for (const action of [{ type: "PassPriority" } as GameAction, manualLandTap]) {
        mockSubmitAction.mockClear();
        void guest.submitAction(action, 1).catch(() => undefined);
        const requestId = await lastRequestId(conn, "action", after);
        after = requestId;
        const frame = ((await conn.getSentMessages()) as P2PMessage[]).find((sent) =>
          sent.type === "action" && sent.requestId === requestId);
        expect(frame).toMatchObject({ type: "action", action });
        const bytes = await wire.encodeWireMessage(frame as P2PMessage);
        // The real envelope (raw or gzipped by size), not the suite's sentinel codec.
        expect(bytes[0]).not.toBe(0xff);
        await seat.simulateData(bytes);

        expect(mockSubmitAction).toHaveBeenCalledExactlyOnceWith(action, 1);
      }
      const delivered = mockSubmitAction.mock.calls[0][0] as GameAction;
      expect(delivered.type === "TapLandForMana" && delivered.data.payment_mode).toEqual({ type: "Manual" });
    } finally {
      guest.dispose();
      adapter.dispose();
    }
  });

  it("holds the seat on guest disconnect and NEVER auto-concedes on grace expiry", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    // Capture g1's token before it drops, to prove the seat stays reclaimable.
    const setup = (await g1.getSentMessages()).find(
      (m): m is { type: "game_setup"; playerToken: string } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "game_setup",
    );
    const token = setup!.playerToken;

    // Capture the disconnect-with-choice event.
    const events: Array<{ type: string }> = [];
    adapter.onEvent((e) => events.push(e));

    g1.simulateClose(); // guest 1 drops

    // Adapter emits the choice event so the host can decide — but takes no
    // automatic action against the dropped player.
    expect(
      events.find((e) => e.type === "opponentDisconnectedWithChoice"),
    ).toBeDefined();

    // Advance well past the old grace window — a dropped player must NOT be
    // auto-conceded. The seat is held indefinitely, waiting for them.
    mockSubmitAction.mockClear();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(mockSubmitAction).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "Concede" }),
      expect.anything(),
    );

    // The seat is still reclaimable long after the old grace window: a
    // reconnect with the original token still yields a reconnect_ack — proving
    // the seat was held, not conceded or freed.
    const g1Reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: token,
    });
    await Promise.resolve();
    await Promise.resolve();
    const ack = (await g1Reconnect.getSentMessages()).find(
      (m) =>
        typeof m === "object" &&
        m !== null &&
        (m as { type: string }).type === "reconnect_ack",
    );
    expect(ack).toBeDefined();
  });

  it("cancels grace timer and resumes on reconnect with valid token", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    // Capture token before disconnect.
    const setup = (await g1.getSentMessages()).find(
      (m): m is { type: "game_setup"; playerToken: string } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "game_setup",
    );
    const token = setup!.playerToken;

    g1.simulateClose();

    // Reconnect within grace.
    const g1Reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: token,
    });
    await Promise.resolve();
    await Promise.resolve();

    // Reconnecting guest gets a reconnect_ack.
    const ack = (await g1Reconnect.getSentMessages()).find(
      (m) =>
        typeof m === "object" &&
        m !== null &&
        (m as { type: string }).type === "reconnect_ack",
    );
    expect(ack).toBeDefined();

    // Advance past what would have been grace expiry — concede must NOT fire.
    mockSubmitAction.mockClear();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(mockSubmitAction).not.toHaveBeenCalled();
  });

  it("reserves a reconnect seat through its ACK and ignores duplicate or pending actions", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "game_setup",
    );
    const pendingSnapshot = deferred<{
      state: GameState;
      actions: GameAction[];
      autoPassRecommended: boolean;
    }>();
    (mockGetViewerSnapshot as unknown as {
      mockImplementationOnce: (implementation: () => Promise<unknown>) => void;
    }).mockImplementationOnce(() => pendingSnapshot.promise);
    guest.simulateClose();

    const reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await reconnect.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    const duplicate = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();

    expect(mockSubmitAction).not.toHaveBeenCalled();
    expect((await duplicate.getSentMessages()).some(
      (message) => (message as { type?: string }).type === "reconnect_rejected",
    )).toBe(true);

    // Closing the reserved channel must release only its reservation, leaving
    // the seat disconnected and eligible for a later retry.
    reconnect.simulateClose();
    pendingSnapshot.resolve({
      state: { players: [], objects: {}, waiting_for: { type: "Priority", data: { player: 1 } } } as unknown as GameState,
      actions: [{ type: "PassPriority" }],
      autoPassRecommended: false,
    });
    await flushPromises();

    const retry = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();
    const messages = await retry.getSentMessages();
    expect(messages.map((message) => (message as { type?: string }).type)).toContain("reconnect_ack");
    const action = retry.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await action;
    expect(mockSubmitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 1);
  });

  it.each(["handoff", "queued ACK", "written ACK"] as const)(
    "cancels reconnect at %s when Concede starts without consuming the token",
    async (phase) => {
      const { adapter, emitConnection } = makeHost(2);
      const encode = vi.mocked(encodeWireMessage);
      const originalEncode = encode.getMockImplementation()!;
      const entered = deferred<void>();
      const release = deferred<void>();
      const concedeResult = deferred<void>();
      try {
        await adapter.initialize();
        const guest = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
        await adapter.initializeGame();
        const setup = (await guest.getSentMessages()).find((m) => (m as P2PMessage).type === "game_setup") as Extract<P2PMessage, { type: "game_setup" }>;
        const host = adapter as unknown as {
          reconnectHandoff: (pid: number) => Promise<unknown>;
          pendingReconnectSessions: Map<number, unknown>;
          guestSessions: Map<number, unknown>;
          disconnectedSeats: Map<number, unknown>;
          concedingSeats: Set<number>;
          gameRunState: string;
        };
        guest.simulateClose();
        let concession: Promise<void> | undefined;
        mocks.submitAction.mockImplementationOnce(async () => {
          await concedeResult.promise;
          throw new AdapterError(AdapterErrorCode.ACTION_NOT_SENT, "not sent", false);
        });
        if (phase === "handoff") {
          const original = host.reconnectHandoff.bind(host);
          vi.spyOn(host, "reconnectHandoff").mockImplementationOnce(async (pid) => {
            const result = await original(pid);
            entered.resolve();
            await release.promise;
            return result;
          });
        } else {
          encode.mockImplementation(async (message) => {
            if (message.type === "reconnect_ack") {
              entered.resolve();
              if (phase === "queued ACK") await release.promise;
            }
            return originalEncode(message);
          });
        }
        // Open the channel explicitly so the written-ACK barrier can begin
        // Concede inside conn.send, before the awaiting promotion resumes.
        const reconnect = new FakeOpenableConnection();
        if (phase === "written ACK") {
          const send = reconnect.send.bind(reconnect);
          vi.spyOn(reconnect, "send").mockImplementation((data) => {
            send(data);
            const bytes = data as Uint8Array;
            const message = JSON.parse(new TextDecoder().decode(bytes.subarray(1))) as P2PMessage;
            if (message.type === "reconnect_ack") concession = adapter.concedeDisconnected(1);
          });
        }
        emitConnection(reconnect as unknown as DataConnection);
        reconnect.fireOpen();
        await reconnect.simulateData({ type: "reconnect", playerToken: setup.playerToken!, wireProtocolVersion: WIRE_PROTOCOL_VERSION });
        await entered.promise;
        if (phase !== "written ACK") concession = adapter.concedeDisconnected(1);
        await flushPromises(30);
        expect(mocks.submitAction).toHaveBeenCalledTimes(1);
        expect(host.pendingReconnectSessions.has(1)).toBe(false);
        release.resolve();
        await flushPromises(40);
        expect(host.guestSessions.has(1)).toBe(false);
        expect(host.gameRunState).toBe("paused-disconnect");
        expect(await reconnect.getSentMessages()).not.toContainEqual(expect.objectContaining({ type: "reconnect_rejected" }));
        await reconnect.simulateData({ type: "action", senderPlayerId: 1, action: { type: "PassPriority" } });
        expect(mocks.submitAction).toHaveBeenCalledTimes(1);
        concedeResult.resolve();
        await concession;
        expect(host.concedingSeats.size).toBe(0);
        expect(host.disconnectedSeats.has(1)).toBe(true);
        encode.mockImplementation(originalEncode);
        const retry = await joinGuest(emitConnection, { type: "reconnect", playerToken: setup.playerToken! });
        await flushPromises(40);
        expect(await retry.getSentMessages()).toContainEqual(expect.objectContaining({ type: "reconnect_ack" }));
      } finally {
        release.resolve();
        concedeResult.resolve();
        encode.mockImplementation(originalEncode);
        adapter.dispose();
      }
    },
  );

  it.each([false, true])("keeps unknown outcome fenced without authority proof (disposed=%s)", async (disposeWhilePending) => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    markStarted(adapter);
    if (!disposeWhilePending) {
      mockGetState.mockRejectedValueOnce(new Error("WASM snapshot unavailable"));
    }
    const pending = deferred<void>();
    mocks.submitAction.mockImplementationOnce(async () => {
      await pending.promise;
      throw new Error("unknown after send");
    });
    const call = adapter.concedeDisconnected(1);
    const host = adapter as unknown as { concedingSeats: Set<number>; eliminatedSeats: Set<number> };
    expect(host.concedingSeats.has(1)).toBe(true);
    if (disposeWhilePending) adapter.dispose();
    pending.resolve();
    await call;
    expect(host.concedingSeats.has(1)).toBe(!disposeWhilePending);
    expect(host.eliminatedSeats.has(1)).toBe(false);
    adapter.dispose();
  });

  it("keeps a seat disconnected when its reconnect ACK is dropped before the write", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "game_setup",
    );
    const pendingSnapshot = deferred<{
      state: GameState;
      actions: GameAction[];
      autoPassRecommended: boolean;
    }>();
    (mockGetViewerSnapshot as unknown as {
      mockImplementationOnce: (implementation: () => Promise<unknown>) => void;
    }).mockImplementationOnce(() => pendingSnapshot.promise);
    guest.simulateClose();

    const reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    // The handoff is still resolving, then the data channel drops before the
    // queued reconnect_ack can reach `conn.send`.
    reconnect.open = false;
    pendingSnapshot.resolve({
      state: remoteState("dropped reconnect acknowledgement"),
      actions: [{ type: "PassPriority" }],
      autoPassRecommended: false,
    });
    await flushPromises();

    const host = adapter as unknown as {
      guestSessions: Map<number, unknown>;
      pendingReconnectSessions: Map<number, unknown>;
      disconnectedSeats: Map<number, unknown>;
      gameRunState: string;
    };
    expect(await reconnect.getSentMessages()).toEqual([]);
    expect(host.guestSessions.has(1)).toBe(false);
    expect(host.pendingReconnectSessions.has(1)).toBe(false);
    expect(host.disconnectedSeats.has(1)).toBe(true);
    expect(host.gameRunState).toBe("paused-disconnect");

    const retry = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();
    expect((await retry.getSentMessages()).some(
      (message) => (message as { type?: string }).type === "reconnect_ack",
    )).toBe(true);
  });

  it("rejects a reconnect when its native handoff cannot be built", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "game_setup",
    );
    guest.simulateClose();

    const host = adapter as unknown as { nativeBridge: object | null };
    host.nativeBridge = { isGuestAttached: () => true, suspendGuest: () => undefined };
    const reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();

    expect((await reconnect.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "reconnect_rejected",
    )).toMatchObject({
      type: "reconnect_rejected",
      reason: "Reconnect acknowledgement failed",
    });
  });

  it("serializes a native reconnect behind an in-flight native revision delivery", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "game_setup",
    );
    guest.simulateClose();

    const host = adapter as unknown as {
      nativeBridge: object | null;
      nativeDeliveredViews: Map<number, { revision: number; snapshot: EngineSnapshot }>;
      authoritativeRevision: number;
      enqueueDelivery: (operation: () => Promise<void>) => Promise<void>;
    };
    const oldSnapshot: EngineSnapshot = {
      state: remoteState("native revision one"),
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 1,
    };
    const currentSnapshot: EngineSnapshot = {
      state: remoteState("native revision two"),
      legalResult: { actions: [{ type: "PassPriority" }], autoPassRecommended: false },
      seq: 2,
    };
    host.nativeBridge = { isGuestAttached: () => true, suspendGuest: () => undefined };
    host.nativeDeliveredViews.set(1, { revision: 1, snapshot: oldSnapshot });
    host.authoritativeRevision = 1;
    const revisionDelivery = deferred<void>();
    const inFlightRevision = host.enqueueDelivery(async () => {
      host.authoritativeRevision = 2;
      await revisionDelivery.promise;
      host.nativeDeliveredViews.set(1, { revision: 2, snapshot: currentSnapshot });
    });

    const reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();
    expect((await reconnect.getSentMessages()).some(
      (message) => (message as { type?: string }).type === "reconnect_ack",
    )).toBe(false);

    revisionDelivery.resolve();
    await inFlightRevision;
    await flushPromises();

    const ack = (await reconnect.getSentMessages()).find(
      (message): message is { type: "reconnect_ack"; revision: number; state: { label: string } } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "reconnect_ack",
    );
    expect(ack).toMatchObject({
      revision: 2,
      state: { label: "native revision two" },
    });
  });

  it("serializes a WASM reconnect with a queued final state and terminal delivery", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "game_setup",
    );
    const oldState = remoteState("before final state");
    const finalState = {
      ...remoteState("final state"),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    let viewerState = oldState;
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: () => Promise<unknown>) => void;
    }).mockImplementation(async () => ({
      state: viewerState,
      actions: [],
      autoPassRecommended: false,
    }));
    mockGetSnapshot.mockResolvedValueOnce({
      state: finalState,
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 99,
    });

    const host = adapter as unknown as {
      enqueueDelivery: (operation: () => Promise<void>) => Promise<void>;
      broadcastStateUpdate: (
        transition: {
          result: { events: GameEvent[]; log_entries?: GameLogEntry[] };
          generation: number;
        },
        terminalReason?: string,
      ) => Promise<void>;
    };
    const releaseDelivery = deferred<void>();
    const inFlightDelivery = host.enqueueDelivery(async () => {
      await releaseDelivery.promise;
    });

    guest.simulateClose();
    const reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    viewerState = finalState;
    const finalBroadcast = host.broadcastStateUpdate({
      result: { events: [], log_entries: [] },
      generation: (adapter as unknown as { browserMutationGeneration: number }).browserMutationGeneration,
    }, "Game complete");

    releaseDelivery.resolve();
    await inFlightDelivery;
    await finalBroadcast;
    await flushPromises();

    const messages = await reconnect.getSentMessages();
    const ack = messages.find(
      (message): message is { type: "reconnect_ack"; revision: number; state: { label: string } } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "reconnect_ack",
    );
    const update = messages.find(
      (message): message is { type: "state_update"; revision: number; state: { label: string } } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "state_update",
    );
    const terminalIndex = messages.findIndex(
      (message) => typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "terminal_result",
    );

    expect(ack).toMatchObject({ state: { label: "final state" } });
    expect(update).toMatchObject({ state: { label: "final state" } });
    expect(update!.revision).toBeGreaterThan(ack!.revision);
    expect(terminalIndex).toBeGreaterThan(messages.indexOf(update!));
  });

  it("resumes a manual pause only after the last disconnected seat is resolved", async () => {
    const { adapter } = makeHost(2, 5_000);
    await adapter.initialize();
    markStarted(adapter);
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    adapter.requestPause();
    adapter.requestResume();

    expect(events.map((event) => event.type)).toEqual(["gamePaused", "gameResumed"]);

    const host = adapter as unknown as {
      disconnectedSeats: Map<number, { disconnectedAt: number; timer: null }>;
    };
    host.disconnectedSeats.set(1, { disconnectedAt: Date.now(), timer: null });
    adapter.requestPause();
    adapter.requestResume();

    expect(events.filter((event) => event.type === "gameResumed")).toHaveLength(1);
  });

  it("replays a native AI driver fault after reconnecting guest's snapshot", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type: string }).type === "game_setup",
    );
    expect(setup).toBeDefined();
    guest.simulateClose();

    const fault: { id: number; revision: number; message: string } = {
      id: 7,
      revision: 3,
      message: "Native AI driver stopped",
    };
    const host = adapter as unknown as {
      authoritativeRevision: number;
      handleNativeAiDriverFault: (driverFault: typeof fault) => Promise<void>;
    };
    host.authoritativeRevision = fault.revision;
    await host.handleNativeAiDriverFault(fault);

    const reconnectedGuest = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();

    const messages = await reconnectedGuest.getSentMessages();
    expect(messages.map((message) => (message as { type: string }).type)).toEqual([
      "reconnect_ack",
      "ai_driver_fault",
      "player_latencies",
    ]);
    expect(messages[1]).toMatchObject({ type: "ai_driver_fault", ...fault });
  });

  it("waits for a resumed native fault's final revision before replaying it to a reconnecting guest", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type: string }).type === "game_setup",
    );
    expect(setup).toBeDefined();
    guest.simulateClose();

    const host = adapter as unknown as {
      nativeAiDriverFault: { id: number; revision: number; message: string } | null;
      deliveredNativeAiDriverFault: { id: number; revision: number; message: string } | null;
    };
    host.nativeAiDriverFault = { id: 7, revision: 3, message: "Native AI driver stopped" };
    host.deliveredNativeAiDriverFault = null;

    const reconnectedGuest = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await flushPromises();

    const messageTypes = (await reconnectedGuest.getSentMessages()).map(
      (message) => (message as { type: string }).type,
    );
    expect(messageTypes).toContain("reconnect_ack");
    expect(messageTypes).not.toContain("ai_driver_fault");
  });

  it("renders a persisted native AI driver fault once when the host resumes", async () => {
    const { peer, onGuestConnected } = createFakePeer();
    const fault = { id: 7, revision: 3, message: "Native AI driver stopped" };
    const adapter = new P2PHostAdapter(
      {
        player: { main_deck: ["Mountain"], sideboard: [] },
        opponent: { main_deck: ["Forest"], sideboard: [] },
        ai_decks: [],
      },
      peer as unknown as Peer,
      onGuestConnected,
      2,
      commanderConfig(),
      undefined,
      5_000,
      undefined,
      true,
      undefined,
      {
        gameId: "native-resume-fault",
        roomCode: "ABCDE",
        resumeData: {
          session: {
            gameId: "native-resume-fault",
            roomCode: "ABCDE",
            sessionKey: "native-resume-fault-session",
            useBroker: false,
            playerTokens: {},
            guestDecks: {},
            kickedTokens: [],
            eliminatedSeats: [],
            playerCount: 2,
            hostDeckData: {
              player: { main_deck: ["Mountain"], sideboard: [] },
              opponent: { main_deck: ["Forest"], sideboard: [] },
              ai_decks: [],
            },
            gameStarted: true,
            nativeAiDriverFault: fault,
            nativeSession: {
              gameCode: "native-game",
              fullKey: { game_code: "native-game", generation: 1 },
              playerTokens: { 0: "native-host-token" },
            },
          },
        },
      },
      {},
    );
    nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_HOST_ATTACHMENT);

    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();

    const onNativeEvent = nativeWebSocketMocks.onEvent.mock.calls[0]?.[0] as
      | ((event: WsAdapterEvent) => void)
      | undefined;
    if (!onNativeEvent) throw new Error("Native bridge did not register a WebSocket event listener");

    const finalSnapshot: EngineSnapshot = {
      state: remoteState("native AI final state"),
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 3,
    };
    onNativeEvent({
      type: "stateChanged",
      snapshot: finalSnapshot,
      events: [],
      serverRevision: fault.revision,
    });
    await flushPromises();
    const host = adapter as unknown as {
      handleNativeAiDriverFault: (driverFault: typeof fault) => Promise<void>;
    };
    await host.handleNativeAiDriverFault(fault);
    await host.handleNativeAiDriverFault(fault);
    await host.handleNativeAiDriverFault({ ...fault, id: fault.id + 1 });

    expect(events).toContainEqual(expect.objectContaining({
      type: "stateChanged",
      snapshot: finalSnapshot,
      events: [],
    }));
    expect(events).toContainEqual({ type: "error", message: fault.message });
  });

  it("kick adds token to denylist; subsequent reconnect with same token is rejected", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000, undefined, {
      gameId: "kick-commit",
      roomCode: "ABCDE",
    });
    const hostEvents: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => hostEvents.push(event));
    await adapter.initialize();
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const remaining = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    const setup = (await g1.getSentMessages()).find(
      (m): m is { type: "game_setup"; playerToken: string } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "game_setup",
    );
    const token = setup!.playerToken;

    // Kick guest 1.
    remaining.sent.length = 0;
    await adapter.kickPlayer(1, "Kicked for testing");
    await flushPromises(20);
    // Concede submitted to engine for guest 1.
    expect(mockSubmitAction).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "Concede",
        data: { player_id: 1 },
      }),
      1,
    );
    expect(hostEvents.filter((event) => event.type === "playerKicked" && event.playerId === 1)).toHaveLength(1);
    expect(await remaining.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "player_kicked",
      playerId: 1,
    }));
    const savedCalls = persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<
      [string, { eliminatedSeats: number[] }]
    >;
    expect(savedCalls[savedCalls.length - 1]?.[1].eliminatedSeats.filter((pid) => pid === 1)).toHaveLength(1);

    // Attempt reconnect with the kicked token → reconnect_rejected.
    const rejoinAttempt = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: token,
    });
    const rejected = (await rejoinAttempt.getSentMessages()).find(
      (m) =>
        typeof m === "object" &&
        m !== null &&
        (m as { type: string }).type === "reconnect_rejected",
    );
    expect(rejected).toBeDefined();
  });

  it("keeps a kicked token denied without claiming gameplay elimination after definite Concede rejection", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000, undefined, {
      gameId: "kick-noncommit",
      roomCode: "ABCDE",
    });
    const hostEvents: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => hostEvents.push(event));
    await adapter.initialize();
    const kicked = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const remaining = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    const setup = (await kicked.getSentMessages()).find(
      (m): m is { type: "game_setup"; playerToken: string } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "game_setup",
    );
    const token = setup!.playerToken;
    remaining.sent.length = 0;
    mockSubmitAction.mockRejectedValueOnce(new AdapterError(
      AdapterErrorCode.ACTION_NOT_SENT,
      "WebSocket not connected",
      false,
    ));

    await adapter.kickPlayer(1, "Kicked for testing");

    const savedCalls = persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<
      [string, { kickedTokens: string[]; eliminatedSeats: number[] }]
    >;
    const saved = savedCalls[savedCalls.length - 1]?.[1];
    expect(saved?.kickedTokens).toContain(token);
    expect(saved?.eliminatedSeats).not.toContain(1);
    const host = adapter as unknown as {
      disconnectedSeats: Map<number, unknown>;
      eliminatedSeats: Set<number>;
      gameRunState: string;
    };
    expect(host.disconnectedSeats.has(1)).toBe(true);
    expect(host.gameRunState).toBe("paused-disconnect");
    expect(hostEvents).toContainEqual(expect.objectContaining({
      type: "opponentDisconnectedWithChoice",
      playerId: 1,
    }));
    expect(hostEvents).not.toContainEqual(expect.objectContaining({ type: "playerKicked", playerId: 1 }));
    expect(await remaining.getSentMessages()).not.toContainEqual(expect.objectContaining({
      type: "player_kicked",
      playerId: 1,
    }));
    expect(await kicked.getSentMessages()).toContainEqual(expect.objectContaining({ type: "kick" }));

    const rejoinAttempt = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: token,
    });
    expect(await rejoinAttempt.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "reconnect_rejected",
    }));
    await adapter.concedeDisconnected(1);
    expect(mockSubmitAction).toHaveBeenCalledTimes(2);
    expect(host.eliminatedSeats.has(1)).toBe(true);
    expect(host.gameRunState).toBe("running");
    adapter.dispose();
  });

  it("rejects reconnect with unknown token", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const attempt = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: "unknown-token-foo",
    });
    const rejected = (await attempt.getSentMessages()).find(
      (m) =>
        typeof m === "object" &&
        m !== null &&
        (m as { type: string }).type === "reconnect_rejected",
    );
    expect(rejected).toBeDefined();
  });

  it("rejects actions from an eliminated seat before reaching the engine", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    // Guest 1 concedes (self-concede path via wire "concede" message). The
    // submitAction triggered by the concede handler is the ONLY WASM call we
    // expect for this seat from here on.
    await g1.simulateData({ type: "concede" });
    await Promise.resolve();
    await Promise.resolve();
    const concedeCallCount = mockSubmitAction.mock.calls.length;

    // Any further action from guest 1 must be short-circuited by the
    // adapter — no additional engine round-trip may happen.
    await g1.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await Promise.resolve();

    expect(mockSubmitAction.mock.calls.length).toBe(concedeCallCount);
  });

  it("kick broadcasts player_kicked; host-continue broadcasts player_conceded", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const g2 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    // Guest 1 disconnects → host chooses "continue without them".
    g2.sent.length = 0;
    // Simulate g1 disconnect, then call concedeDisconnected on its seat.
    await adapter.concedeDisconnected(1);

    // Remaining guest (g2) receives player_conceded (not player_kicked).
    const wireConceded = (await g2.getSentMessages()).find(
      (m) =>
        typeof m === "object" &&
        m !== null &&
        (m as { type: string }).type === "player_conceded",
    );
    const wireKicked = (await g2.getSentMessages()).find(
      (m) =>
        typeof m === "object" &&
        m !== null &&
        (m as { type: string }).type === "player_kicked",
    );
    expect(wireConceded).toBeDefined();
    expect(wireKicked).toBeUndefined();
  });

  it("terminateGame broadcasts host_left to every live guest session before disposing", async () => {
    // `host_left` is the terminal counterpart to the transient
    // session-close that `dispose()` performs — it tells guests their
    // reconnect backoff would be pointless and short-circuits the
    // `attemptReconnect` loop. Every connected guest must receive it,
    // since guests that miss the signal would re-enter the backoff.
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const g2 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    g1.sent.length = 0;
    g2.sent.length = 0;

    await adapter.terminateGame();

    // The send must happen before the PeerSession is closed — close()
    // itself enqueues a `disconnect` wire message, so we verify
    // `host_left` arrives first in the send queue (not merely present).
    const g1Sent = await g1.getSentMessages();
    const g2Sent = await g2.getSentMessages();
    const g1Types = g1Sent.map((m) => (m as { type: string }).type);
    const g2Types = g2Sent.map((m) => (m as { type: string }).type);
    expect(g1Types[0]).toBe("host_left");
    expect(g2Types[0]).toBe("host_left");
  });

  it("blocks submitAction while paused-disconnect", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    g1.simulateClose();
    // Now in paused-disconnect.
    await expect(adapter.submitAction({ type: "PassPriority" }, 0)).rejects.toThrow(
      /paused-disconnect/,
    );
  });

  it("blocks AI proposal submission while paused-disconnect", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    g1.simulateClose();

    await expect(adapter.submitAiActionProposal({
      token: "proposal-paused",
      semanticOwner: 0,
      actor: 0,
      action: { type: "PassPriority" },
    })).rejects.toMatchObject({
      code: "P2P_PAUSED",
    });
    expect(mocks.submitAiActionProposal).not.toHaveBeenCalled();
  });

  // Regression guard: the wire must carry legalActionsByObject, spellCosts,
  // engine-authored mana-payment shortcut actions, and derived copy views
  // across game_setup, state_update, and reconnect_ack. Dropping these fields
  // — even though the flat `legalActions` array still arrives — leaves guests
  // unable to click cards in their hand, because the frontend card-click
  // dispatch (PlayerHand.tsx et al.) routes through
  // collectObjectActions(legalActionsByObject, objectId), which returns []
  // when the map is undefined. Mulligan / pass-priority still worked pre-fix
  // because those dispatch as plain GameActions, which is why the original
  // bug evaded detection for so long. This test locks in the fix at every
  // wire site so a future refactor cannot silently regress.
  it.each([
    { normalTotal: 0, chooser: 1 },
    { normalTotal: 2, chooser: 0 },
    ...declarationCases.map((payment) => ({ normalTotal: 2, chooser: declarationProjection(payment).chooser, payment })),
    { normalTotal: 0, chooser: 1, payment: true },
    { normalTotal: 2, chooser: 0, payment: true },
  ])("wire protocol round-trips legal projections on every send site (normal total=$normalTotal, chooser=$chooser, payment=$payment)", async ({ normalTotal, chooser, payment }) => {
    const { deriveChoice, expectChoice } = typeof payment === "string"
      ? declarationProjection(payment)
      : { deriveChoice: payment ? paymentDerived : ponderDerived, expectChoice: payment ? expectPaymentView : expectPonderView };
    // Seed the mocked engine's legal-actions response with non-empty
    // per-object grouping and spell costs. The host adapter is expected to
    // forward these verbatim to every guest via game_setup, state_update,
    // and reconnect_ack.
    const legalActionsByObject = {
      "42": [{ type: "CastSpell", data: { object_id: 42, targets: [] } }],
      "43": [{ type: "PlayLand", data: { object_id: 43 } }],
    };
    const spellCosts = {
      "42": { generic: 1, colored: { R: 1 } },
    };
    const manaPaymentShortcutActions: GameAction[] = [{ type: "PassPriority" }];
    const copiedPermanents = [42];
    const legendCandidateIdentities = {
      "42": "TokenCopy" as const,
      "43": "Unknown" as const,
    };
    // Cast via `unknown` because the hoisted mock's default return is inferred
    // as `{ actions: never[]; autoPassRecommended: boolean }`, which would
    // reject our richer payload. The adapter consumes the full
    // `LegalActionsResult` / `ViewerSnapshot` shape regardless of the mock's
    // narrow signature. Populate `getViewerSnapshot` because the transition
    // mock delegates its viewer-scoped state/actions to that read.
    // Same unknown-cast pattern as the original `mocks.getLegalActions.mockResolvedValue`
    // — the hoisted mock's default return type is narrower than a full
    // `ViewerSnapshot`, so we widen through `unknown` to inject a richer payload.
    (mocks.getViewerSnapshot as unknown as {
      mockImplementation: (fn: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => ({
      state: {
        filteredFor: pid,
        players: [],
        derived: {
          combat_damage_normal_total: normalTotal,
          copied_permanents: copiedPermanents,
          legend_candidate_identities: legendCandidateIdentities,
          ...deriveChoice(pid, chooser),
        },
      },
      actions: [
        { type: "CastSpell", data: { object_id: 42, targets: [] } },
        { type: "PlayLand", data: { object_id: 43 } },
        { type: "PassPriority" },
      ],
      autoPassRecommended: false,
      manaPaymentShortcutActions,
      legalActionsByObject,
      spellCosts,
    }));

    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();

    // ── game_setup ─────────────────────────────────────────────────────────
    const g1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const setup = (await g1.getSentMessages()).find(
      (m): m is {
        type: "game_setup";
        playerToken: string;
        legalActionsByObject?: Record<string, unknown>;
        spellCosts?: Record<string, unknown>;
        manaPaymentShortcutActions?: GameAction[];
        state: {
          derived?: {
            combat_damage_normal_total?: number;
            copied_permanents?: number[];
            legend_candidate_identities?: Record<string, string>;
          };
        };
      } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "game_setup",
    );
    expect(setup).toBeDefined();
    expect(setup!.legalActionsByObject).toEqual(legalActionsByObject);
    expect(setup!.spellCosts).toEqual(spellCosts);
    expect(setup!.manaPaymentShortcutActions).toEqual(manaPaymentShortcutActions);
    expect(setup!.state.derived?.combat_damage_normal_total).toBe(normalTotal);
    expectChoice(setup!.state, chooser === 1);
    expect(setup!.state.derived?.copied_permanents).toEqual(copiedPermanents);
    expect(setup!.state.derived?.legend_candidate_identities).toEqual(legendCandidateIdentities);
    const playerToken = setup!.playerToken;

    // ── state_update ───────────────────────────────────────────────────────
    g1.sent.length = 0;
    await adapter.submitAction({ type: "PassPriority" }, 0);

    const stateUpdate = (await g1.getSentMessages()).find(
      (m): m is {
        type: "state_update";
        legalActionsByObject?: Record<string, unknown>;
        spellCosts?: Record<string, unknown>;
        manaPaymentShortcutActions?: GameAction[];
        state: {
          derived?: {
            combat_damage_normal_total?: number;
            copied_permanents?: number[];
            legend_candidate_identities?: Record<string, string>;
          };
        };
      } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "state_update",
    );
    expect(stateUpdate).toBeDefined();
    expect(stateUpdate!.legalActionsByObject).toEqual(legalActionsByObject);
    expect(stateUpdate!.spellCosts).toEqual(spellCosts);
    expect(stateUpdate!.manaPaymentShortcutActions).toEqual(manaPaymentShortcutActions);
    expect(stateUpdate!.state.derived?.combat_damage_normal_total).toBe(normalTotal);
    expectChoice(stateUpdate!.state, chooser === 1);
    expect(stateUpdate!.state.derived?.copied_permanents).toEqual(copiedPermanents);
    expect(stateUpdate!.state.derived?.legend_candidate_identities).toEqual(legendCandidateIdentities);

    // ── reconnect_ack ──────────────────────────────────────────────────────
    g1.simulateClose();
    const g1Reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken,
    });
    // Two microtask flushes: one for the async handler, one for the nested
    // `void (async () => {...})()` that issues the reconnect_ack send.
    await Promise.resolve();
    await Promise.resolve();

    const ack = (await g1Reconnect.getSentMessages()).find(
      (m): m is {
        type: "reconnect_ack";
        legalActionsByObject?: Record<string, unknown>;
        spellCosts?: Record<string, unknown>;
        manaPaymentShortcutActions?: GameAction[];
        state: {
          derived?: {
            combat_damage_normal_total?: number;
            copied_permanents?: number[];
            legend_candidate_identities?: Record<string, string>;
          };
        };
      } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "reconnect_ack",
    );
    expect(ack).toBeDefined();
    expect(ack!.legalActionsByObject).toEqual(legalActionsByObject);
    expect(ack!.spellCosts).toEqual(spellCosts);
    expect(ack!.manaPaymentShortcutActions).toEqual(manaPaymentShortcutActions);
    expect(ack!.state.derived?.combat_damage_normal_total).toBe(normalTotal);
    expectChoice(ack!.state, chooser === 1);
    expect(ack!.state.derived?.copied_permanents).toEqual(copiedPermanents);
    expect(ack!.state.derived?.legend_candidate_identities).toEqual(legendCandidateIdentities);
  });

  // Browser P2P: what the host puts on the wire, then what the guest publishes from it.
  describe("finished-game result record round-trip", () => {
    const defaultViewerSnapshot = (pid: number) => ({
      state: { filteredFor: pid, players: [] },
      actions: [],
      autoPassRecommended: false,
    });

    it.each(resultDerivedSequences())(
      "browser host sends each result in turn through game_setup and state_update, $label",
      async ({ frames }) => {
        let current = frames[0];
        const viewerSnapshot = mocks.getViewerSnapshot as unknown as {
          mockImplementation: (fn: (pid: number) => Promise<unknown>) => void;
        };
        viewerSnapshot.mockImplementation(async (pid: number) => ({
          state: { ...remoteState(`result-${pid}`), derived: structuredClone(current) },
          actions: [],
          autoPassRecommended: false,
        }));
        try {
          const { adapter, emitConnection } = makeHost(2, 5_000);
          await adapter.initialize();
          const guest = await joinGuest(emitConnection, {
            type: "guest_deck",
            deckData: { player: { main_deck: [], sideboard: [] } },
          });
          await adapter.initializeGame();

          const setup = (await guest.getSentMessages()).find(
            (m): m is { type: "game_setup"; state: GameState } =>
              typeof m === "object" && m !== null && (m as { type: string }).type === "game_setup",
          );
          expect(setup).toBeDefined();
          expectDerivedResult(setup!.state, frames[0], "frame 0 in game_setup");

          for (let index = 1; index < frames.length; index++) {
            current = frames[index];
            guest.sent.length = 0;
            await adapter.submitAction({ type: "PassPriority" }, 0);
            const update = (await guest.getSentMessages()).find(
              (m): m is { type: "state_update"; state: GameState } =>
                typeof m === "object" && m !== null && (m as { type: string }).type === "state_update",
            );
            expect(update, `frame ${index} state_update`).toBeDefined();
            expectDerivedResult(update!.state, frames[index], `frame ${index} in state_update`);
          }
          adapter.dispose();
        } finally {
          viewerSnapshot.mockImplementation(async (pid: number) => defaultViewerSnapshot(pid));
        }
      },
    );

    it.each(resultDerivedSequences())(
      "browser guest replaces the result with each game_setup, state_update and reconnect_ack, $label",
      async ({ frames }) => {
        const { peer } = createFakePeer();
        const conn = new FakeDataConnection();
        const guest = new P2PGuestAdapter(
          { player: { main_deck: [], sideboard: [] } },
          peer as unknown as Peer,
          "host-peer",
          conn as unknown as DataConnection,
        );
        const emitted: P2PAdapterEvent[] = [];
        guest.onEvent((event) => emitted.push(event));
        const changedStates = () => emitted.flatMap((event) =>
          event.type === "stateChanged" ? [event.snapshot.state] : []);
        try {
          await guest.initialize();
          await conn.simulateData({
            type: "game_setup",
            wireProtocolVersion: WIRE_PROTOCOL_VERSION,
            assignedPlayerId: 1,
            playerToken: "seat-token",
            state: { ...remoteState("result-setup"), derived: structuredClone(frames[0]) },
            events: [],
            legalActions: [],
            autoPassRecommended: false,
            manaPaymentShortcutActions: [],
          });
          await guest.initializeGame();
          expectDerivedResult(await guest.getState(), frames[0], "frame 0 in game_setup (getState)");
          expectDerivedResult(
            (await guest.getSnapshot()).state, frames[0], "frame 0 in game_setup (getSnapshot)",
          );
          expect(changedStates(), "frame 0 game_setup stateChanged").toHaveLength(0);

          for (let index = 1; index < frames.length; index++) {
            const before = changedStates().length;
            await conn.simulateData({
              type: "state_update",
              revision: 5 + index,
              events: [],
              legalActions: [],
              autoPassRecommended: false,
              state: { ...remoteState(`result-update-${index}`), derived: structuredClone(frames[index]) },
            });
            expectDerivedResult(await guest.getState(), frames[index], `frame ${index} in state_update (getState)`);
            expectDerivedResult(
              (await guest.getSnapshot()).state, frames[index], `frame ${index} in state_update (getSnapshot)`,
            );
            const changed = changedStates().slice(before);
            expect(changed, `frame ${index} state_update stateChanged`).toHaveLength(1);
            expectDerivedResult(changed[0], frames[index], `frame ${index} in state_update (stateChanged)`);
          }

          // Neither the setup's result nor the last one.
          const before = changedStates().length;
          await conn.simulateData({
            type: "reconnect_ack",
            wireProtocolVersion: WIRE_PROTOCOL_VERSION,
            assignedPlayerId: 1,
            revision: 5 + frames.length,
            state: { ...remoteState("result-reconnect"), derived: structuredClone(frames[1]) },
            legalActions: [],
            autoPassRecommended: false,
            manaPaymentShortcutActions: [],
          });
          expectDerivedResult(await guest.getState(), frames[1], "frame 1 in reconnect_ack (getState)");
          expectDerivedResult(
            (await guest.getSnapshot()).state, frames[1], "frame 1 in reconnect_ack (getSnapshot)",
          );
          const changed = changedStates().slice(before);
          expect(changed, "frame 1 reconnect_ack stateChanged").toHaveLength(1);
          expectDerivedResult(changed[0], frames[1], "frame 1 in reconnect_ack (stateChanged)");
        } finally {
          guest.dispose();
        }
      },
    );
  });

  it("keeps turn-controller auto-pass recommendations viewer-scoped on setup, update, and reconnect", async () => {
    const viewerSnapshot = (pid: number) => ({
      state: {
        filteredFor: pid,
        players: [],
        active_player: 2,
        priority_player: 1,
        phase: "Upkeep",
        waiting_for: { type: "Priority", data: { player: 2 } },
        turn_decision_controller: 1,
        priority_passing_modes: pid === 1 ? { "1": "SkipLowUseWindows" } : {},
      },
      actions: pid === 1 ? [{ type: "PassPriority" }] : [],
      autoPassRecommended: pid === 1,
    });
    (mocks.getViewerSnapshot as unknown as {
      mockImplementation: (fn: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => viewerSnapshot(pid));

    const messageOfType = async <T extends { type: string }>(
      conn: FakeOpenableConnection,
      type: T["type"],
    ): Promise<T> => {
      const message = (await conn.getSentMessages()).find(
        (candidate) =>
          typeof candidate === "object"
          && candidate !== null
          && (candidate as { type: string }).type === type,
      );
      expect(message).toBeDefined();
      return message as T;
    };
    type ViewerMessage = {
      type: "game_setup" | "state_update" | "reconnect_ack";
      playerToken?: string;
      state: { priority_passing_modes?: Record<string, string> };
      legalActions: GameAction[];
      autoPassRecommended: boolean;
    };
    const expectControllerView = (message: ViewerMessage) => {
      expect(message.autoPassRecommended).toBe(true);
      expect(message.legalActions).toEqual([{ type: "PassPriority" }]);
      expect(message.state.priority_passing_modes).toEqual({
        "1": "SkipLowUseWindows",
      });
    };
    const expectControlledView = (message: ViewerMessage) => {
      expect(message.autoPassRecommended).toBe(false);
      expect(message.legalActions).toEqual([]);
      expect(message.state.priority_passing_modes).toEqual({});
    };

    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const controller = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const controlled = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const controllerSetup = await messageOfType<ViewerMessage & { playerToken: string }>(
      controller,
      "game_setup",
    );
    const controlledSetup = await messageOfType<ViewerMessage & { playerToken: string }>(
      controlled,
      "game_setup",
    );
    expectControllerView(controllerSetup);
    expectControlledView(controlledSetup);

    controller.sent.length = 0;
    controlled.sent.length = 0;
    await adapter.submitAction({ type: "PassPriority" }, 0);
    expectControllerView(await messageOfType<ViewerMessage>(controller, "state_update"));
    expectControlledView(await messageOfType<ViewerMessage>(controlled, "state_update"));

    controller.simulateClose();
    const reconnectedController = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: controllerSetup.playerToken,
    });
    await flushPromises();
    expectControllerView(
      await messageOfType<ViewerMessage>(reconnectedController, "reconnect_ack"),
    );

    controlled.simulateClose();
    const reconnectedControlled = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: controlledSetup.playerToken,
    });
    await flushPromises();
    expectControlledView(
      await messageOfType<ViewerMessage>(reconnectedControlled, "reconnect_ack"),
    );
  });

  it("state_update broadcasts engine log entries to guests", async () => {
    const logEntries = [debugLogEntry("AI guesses Nonland")];
    const events: GameEvent[] = [{ type: "ChoiceMade", data: { player: 1 } } as unknown as GameEvent];
    (mocks.submitAction as unknown as {
      mockResolvedValueOnce: (value: unknown) => void;
    }).mockResolvedValueOnce({ events, log_entries: logEntries });

    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    guest.sent.length = 0;
    await adapter.submitAction({ type: "PassPriority" }, 0);

    const stateUpdate = (await guest.getSentMessages()).find(
      (m): m is { type: "state_update"; logEntries?: GameLogEntry[] } =>
        typeof m === "object" && m !== null && (m as { type: string }).type === "state_update",
    );
    expect(stateUpdate).toBeDefined();
    expect(stateUpdate!.logEntries).toEqual(logEntries);
  });

  it.each(["Resolved", "AllTargetsIllegal", "InterveningIfFalse", "NoLegalTarget", "Countered", undefined] as const)(
    "guest forwards StackResolved outcome %s unchanged", async (outcome) => {
      const { peer } = createFakePeer();
      const conn = new FakeDataConnection();
      const adapter = new P2PGuestAdapter(
        { player: { main_deck: [], sideboard: [] } }, peer as unknown as Peer,
        "host-peer", conn as unknown as DataConnection,
      );
      await adapter.initialize();
      await conn.simulateData({
        type: "game_setup", wireProtocolVersion: WIRE_PROTOCOL_VERSION,
        assignedPlayerId: 1, playerToken: "seat-token", state: remoteState("setup"),
        events: [], legalActions: [], autoPassRecommended: false, manaPaymentShortcutActions: [],
      });
      await adapter.initializeGame();
      const events: GameEvent[] = [{
        type: "StackResolved",
        data: { object_id: 17, ...(outcome === undefined ? {} : { outcome }) },
      }];
      const pending = adapter.submitAction({ type: "PassPriority" }, 1);
      const requestId = await lastRequestId(conn, "action");
      await conn.simulateData({
        type: "state_update", requestId, state: remoteState("completed"), events,
        logEntries: [], legalActions: [], autoPassRecommended: false, manaPaymentShortcutActions: [],
      });
      const result = await pending;
      expect(result.events).toEqual(events);
      adapter.dispose();
    },
  );

  it("guest receive path exposes state_update log entries for pending and unsolicited updates", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();

    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();

    const pendingLogs = [debugLogEntry("AI guesses Land")];
    const pendingEvents: GameEvent[] = [
      { type: "ChoiceMade", data: { player: 1 } } as unknown as GameEvent,
    ];
    const pendingSubmit = adapter.submitAction({ type: "PassPriority" }, 1);
    const requestId = await lastRequestId(conn, "action");
    await conn.simulateData({
      type: "state_update",
      requestId,
      state: remoteState("pending"),
      events: pendingEvents,
      logEntries: pendingLogs,
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await expect(pendingSubmit).resolves.toEqual({
      events: pendingEvents,
      log_entries: pendingLogs,
    });

    const unsolicitedLogs: GameLogEntry[] = [
      debugLogEntry("Player guesses Nonland"),
      {
        seq: 1,
        turn: 1,
        phase: "PreCombatMain",
        category: "Stack",
        segments: [
          { type: "PlayerName", value: { name: "Player 2", player_id: 1 } },
          { type: "Text", value: " casts " },
          { type: "CardName", value: { name: "Twincast", object_id: 263 } },
        ],
        presentation: {
          importance: "Essential",
          tone: "Neutral",
          boundary: "None",
          visibility: "Public",
          kind: { type: "Cast" },
        },
      },
    ];
    const expectedUnsolicitedLogs = structuredClone(unsolicitedLogs);
    const unsolicitedEvents: GameEvent[] = [
      { type: "CardPredicateGuessMade", data: { player: 1 } } as unknown as GameEvent,
    ];
    const unsolicitedState = remoteState("unsolicited");
    await conn.simulateData({
      type: "state_update",
      state: unsolicitedState,
      events: unsolicitedEvents,
      logEntries: unsolicitedLogs,
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });

    // The engine pair now travels as one seq-stamped `EngineSnapshot`.
    expect(emitted).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "stateChanged",
        snapshot: expect.objectContaining({
          state: unsolicitedState,
          seq: expect.any(Number),
        }),
        events: unsolicitedEvents,
        logEntries: expectedUnsolicitedLogs,
      }),
    );
  });

  it("does not replace a guest's newer snapshot with a stale state revision", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();

    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      revision: 8,
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();
    emitted.mockClear();

    await conn.simulateData({
      type: "state_update",
      revision: 9,
      state: remoteState("current"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    emitted.mockClear();

    await conn.simulateData({
      type: "state_update",
      revision: 8,
      state: remoteState("stale"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });

    expect(((await adapter.getState()) as unknown as { label: string }).label).toBe("current");
    expect(emitted).not.toHaveBeenCalled();
  });

  it("answers a stale withheld notice like a stale state, and clears a notice on reconnect", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => emitted.push(event));
    await adapter.initialize();
    const acks = async () => ((await conn.getSentMessages()) as P2PMessage[])
      .filter((m): m is Extract<P2PMessage, { type: "state_ack" }> => m.type === "state_ack")
      .map((m) => m.revision);
    const wire = { legalActions: [], autoPassRecommended: false, manaPaymentShortcutActions: [] };
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      revision: 4,
      state: remoteState("setup"),
      events: [],
      ...wire,
    });
    await adapter.initializeGame();
    await conn.simulateData({ type: "state_update", revision: 5, state: remoteState("current"), events: [], ...wire });
    emitted.length = 0;
    let settled: unknown = null;
    void adapter.submitAction({ type: "PassPriority" }, 1).then((result) => { settled = result; });
    const requestId = await lastRequestId(conn, "action");

    await conn.simulateData({ type: "state_withheld", revision: 4 });
    await flushPromises();
    expect((await acks()).slice(-1)[0]).toBe(5);
    expect(emitted.filter((e) => e.type === "stateDelivery")).toEqual([]);
    expect(settled).toBeNull();

    await conn.simulateData({ type: "state_withheld", revision: 6, requestId });
    await flushPromises();
    expect((await acks()).slice(-1)[0]).toBe(6);
    expect(emitted.filter((e) => e.type === "stateDelivery")).toEqual([
      { type: "stateDelivery", withheld: { revision: 6, reason: P2P_WITHHELD_REASON } },
    ]);
    expect(settled).toEqual({ events: [], log_entries: [], delivery: "withheld" });

    await conn.simulateData({
      type: "reconnect_ack",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      revision: 7,
      state: remoteState("resumed"),
      ...wire,
    });
    expect(emitted.filter((e) => e.type === "stateDelivery").slice(-1)[0]).toEqual({ type: "stateDelivery", withheld: null });

    await conn.simulateData({ type: "state_withheld", revision: 8 });
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      revision: 9,
      state: remoteState("set up again"),
      events: [],
      ...wire,
    });
    expect(emitted.filter((e) => e.type === "stateDelivery").slice(-2)).toEqual([
      { type: "stateDelivery", withheld: { revision: 8, reason: P2P_WITHHELD_REASON } },
      { type: "stateDelivery", withheld: null },
    ]);
    adapter.dispose();
  });

  it("acks the revision the guest has applied, including the held one on a stale drop", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    await adapter.initialize();

    const ackedRevisions = async (): Promise<number[]> => {
      await flushPromises();
      return (await conn.getSentMessages())
        .filter(
          (m): m is { type: "state_ack"; revision: number } =>
            typeof m === "object" && m !== null && (m as { type: string }).type === "state_ack",
        )
        .map((m) => m.revision);
    };

    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      revision: 8,
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();
    expect(await ackedRevisions()).toEqual([8]);

    await conn.simulateData({
      type: "state_update",
      revision: 9,
      state: remoteState("current"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    expect(await ackedRevisions()).toEqual([8, 9]);

    // The stale frame is dropped, but the guest still answers — with the
    // NEWER revision it holds. A host ledger that records transmission cannot
    // observe this; the ack is the only way it learns the seat is ahead.
    await conn.simulateData({
      type: "state_update",
      revision: 8,
      state: remoteState("stale"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    expect(await ackedRevisions()).toEqual([8, 9, 9]);

    // A resumed session re-declares the seat's revision. This test is the
    // guest half only: it drives `P2PGuestAdapter` directly, with no host on
    // the other end. The host half — `recordGuestAck` and the redelivery
    // predicate it feeds — is pinned by the eventual-delivery block below.
    await conn.simulateData({
      type: "reconnect_ack",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      revision: 12,
      state: remoteState("resumed"),
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    expect(await ackedRevisions()).toEqual([8, 9, 9, 12]);
  });

  it("still acks an applied state_update when a stateChanged listener throws", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    await adapter.initialize();

    // Subscriber failure must not prevent state or completion acknowledgement.
    adapter.onEvent((event) => {
      if (event.type === "stateChanged") throw new Error("subscriber blew up");
    });

    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      revision: 3,
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();
    const pending = adapter.submitAction({ type: "PassPriority" }, 1);
    const requestId = await lastRequestId(conn, "action");
    const resolved = vi.fn();
    void pending.then(resolved, vi.fn());

    await conn.simulateData({
      type: "state_update",
      revision: 4,
      completedRequestId: requestId,
      state: remoteState("current"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await flushPromises();

    const acked = (await conn.getSentMessages())
      .filter(
        (m): m is { type: "state_ack"; revision: number } =>
          typeof m === "object" && m !== null && (m as { type: string }).type === "state_ack",
      )
      .map((m) => m.revision);
    expect(acked).toEqual([3, 4]);
    await vi.waitFor(() => expect(resolved).toHaveBeenCalledExactlyOnceWith({ events: [], log_entries: [], delivery: "advanced" }));
  });

  it("guest receive path resolves action_noop without replacing its cached snapshot", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();
    const setupState = remoteState("setup");
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: setupState,
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();
    const cachedSnapshot = await adapter.getSnapshot();
    emitted.mockClear();

    const pending = adapter.submitAction({
      type: "Debug",
      data: {
        type: "CreateCard",
        data: {
          card_name: "Lightning Bolt",
          owner: 1,
          zone: "Hand",
          run_etb: false,
          nonlegendary: false,
          creation_kind: "Card",
          count: 0,
        },
      },
    }, 1);
    await conn.simulateData({ type: "action_noop", requestId: await lastRequestId(conn, "action") });

    await expect(pending).resolves.toEqual({ events: [], log_entries: [], delivery: "no-op" });
    expect(await adapter.getSnapshot()).toBe(cachedSnapshot);
    expect(emitted).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "stateChanged" }),
    );
  });

  /** A guest adapter past its `game_setup` handshake, ready to submit. */
  async function joinedGuest(): Promise<{ adapter: P2PGuestAdapter; conn: FakeDataConnection }> {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    await adapter.initialize();
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();
    return { adapter, conn };
  }

  it.each((["CasualtyDelegated", "TeamworkDelegated", "ConspireDelegated", "CastDelegated"] as const)
    .flatMap(name => kickerActions.map(action => [name, action] as const)))(
    "sends the delegated %s answer once through the guest %j",
    async (name, action) => {
      const { wait, view, interaction } = capturedDeclaration(name);
      const { chooser } = declarationProjection(name);
      expect(chooser).toBe(1);
      expect(wait.data.player).toBe(0);
      const opportunity = interaction!.opportunities[0];
      if (opportunity.response.type !== "exactChoices") throw Error("Expected exact choices");
      const choice = opportunity.response.data.choices.find(({ surfaces }) =>
        surfaces.some(surface => action.type === "DecideOptionalCost"
          ? surface.type === "value" && surface.data.role === "pay" && surface.data.value === String(action.data.index)
          : surface.type === "action" && surface.data.code === "cancelCast"));
      if (!choice) throw Error("Missing captured answer");
      const submission: InteractionSubmission = {
        interactionId: opportunity.interactionId,
        response: { type: "choose", data: { choiceId: choice.id } },
      };
      for (const type of ["action", "interaction"] as const) {
        const { adapter, conn } = await joinedGuest();
        try {
          await conn.simulateData({
            type: "state_update", revision: 5, events: [], legalActions: [], autoPassRecommended: false,
            viewerInteraction: structuredClone(interaction),
            state: { ...remoteState("delegated"), waiting_for: structuredClone(wait),
              derived: { choice_presentation: structuredClone(view) } },
          });
          const state = await adapter.getState();
          const snapshot = await adapter.getSnapshot();
          for (const published of [state, snapshot.state]) {
            expect(published.waiting_for).toEqual(wait);
            expect(published.derived?.choice_presentation).toEqual(view);
            expect(published.derived?.choice_presentation?.interaction_id).toBe(opportunity.interactionId);
          }
          expect((await adapter.getLegalActions()).viewerInteraction).toEqual(interaction);
          expect(snapshot.legalResult.viewerInteraction).toEqual(interaction);
          await vi.waitFor(async () => expect(await conn.getSentMessages()).toContainEqual(
            expect.objectContaining({ type: "state_ack", revision: 5 }),
          ));
          const before = (await conn.getSentMessages()).length;
          const pending = type === "action"
            ? adapter.submitAction(structuredClone(action), chooser)
            : adapter.submitInteraction(structuredClone(submission), chooser);
          const requestId = await lastRequestId(conn, type);
          await conn.simulateData({ type: "action_noop", requestId });
          await expect(pending).resolves.toMatchObject({ delivery: "no-op" });
          expect((await conn.getSentMessages()).slice(before)).toEqual([
            { type, senderPlayerId: chooser, requestId, ...(type === "action" ? { action } : { submission }) },
          ]);
        } finally {
          adapter.dispose();
        }
      }
    },
  );

  const terminalPrinting = {
    set_code: "m21", collector_number: "272", automatic_art_catalog_version: 1,
  };

  async function terminalReadyGuest(stripProvenance = false): Promise<{
    adapter: P2PGuestAdapter;
    conn: FakeDataConnection;
    result: P2PTerminalResult;
    authority: { sessionKey: string; hostIncarnation: string };
  }> {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const authority = { sessionKey: "guest-terminal-session", hostIncarnation: "host-incarnation-1" };
    const finalState = {
      ...remoteState("guest durable terminal"),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    finalState.objects[271] = buildGameObject({
      id: 271, name: "Forest", zone: "Battlefield", printing: { ...terminalPrinting },
    });
    const commitment = await p2pFinalStateCommitment(finalState);
    if (stripProvenance) delete finalState.objects[271].printing!.automatic_art_catalog_version;
    await adapter.initialize();
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      revision: 7,
      state: finalState,
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
      authority,
    });
    await adapter.initializeGame();
    const result: P2PTerminalResult = {
      key: authority.sessionKey,
      lease: authority,
      recipient: 1,
      revision: 7,
      terminalId: "host-terminal:recipient:1",
      finalStateCommitment: commitment,
      display: { winner: 0, reason: "Game complete" },
    };
    return { adapter, conn, result, authority };
  }

  async function pendingTerminalReconnect() {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const conn = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    conn.stopReceipting();
    await adapter.initializeGame();
    const host = adapter as unknown as {
      authority: { sessionKey: string; hostIncarnation: string };
      sessionKey: string;
      authoritativeRevision: number;
      terminalResult: P2PTerminalResult | null;
      guestSessions: Map<number, { send: (message: P2PMessage) => Promise<boolean>; close: () => void }>;
      pendingReconnectSessions: Map<number, { send: (message: P2PMessage) => Promise<boolean>; close: () => void }>;
      pendingTerminalReconnectAcks: Map<number, {
        session: { send: (message: P2PMessage) => Promise<boolean>; close: () => void };
        revision: number;
        snapshot: EngineSnapshot;
        ready: boolean;
        stateAckReceived: boolean;
        finishing: boolean;
      }>;
      disconnectedSeats: Map<number, { disconnectedAt: number; timer: ReturnType<typeof setTimeout> | null }>;
      completeTerminalReconnectAfterAck: (pid: number, session: never) => Promise<void>;
      deliveryQueue: Promise<void>;
      terminalResultReceipts: Set<number>;
      issuedTerminalResults: Map<number, P2PTerminalResult>;
    };
    const session = host.guestSessions.get(1)!;
    host.guestSessions.delete(1);
    const revision = host.authoritativeRevision;
    const finalState = {
      ...remoteState("pending reconnect terminal"),
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    host.terminalResult = {
      key: host.sessionKey,
      lease: host.authority,
      recipient: 0,
      revision,
      terminalId: "pending-host-terminal",
      finalStateCommitment: await p2pFinalStateCommitment(finalState),
      display: { winner: 0, reason: "Game complete" },
    };
    host.pendingReconnectSessions.set(1, session);
    host.pendingTerminalReconnectAcks.set(1, {
      session,
      revision,
      snapshot: { state: finalState, legalResult: { actions: [], autoPassRecommended: false }, seq: revision },
      ready: true,
      stateAckReceived: true,
      finishing: false,
    });
    host.disconnectedSeats.set(1, { disconnectedAt: Date.now(), timer: null });
    return { adapter, conn, host, session };
  }

  it("accepts a pending reconnect receipt that arrives while terminal send is settling", async () => {
    const { adapter, conn, host, session } = await pendingTerminalReconnect();
    const send = session.send.bind(session);
    vi.spyOn(session, "send").mockImplementation(async (message) => {
      const accepted = await send(message);
      if (message.type === "terminal_result") {
        await conn.simulateData({
          type: "terminal_result_receipt",
          result: message.result,
          authority: message.authority,
        });
      }
      return accepted;
    });

    await host.completeTerminalReconnectAfterAck(1, session as never);
    expect(host.terminalResultReceipts.has(1)).toBe(true);
    expect(host.pendingTerminalReconnectAcks.has(1)).toBe(false);
    expect(host.pendingReconnectSessions.has(1)).toBe(false);
    expect(host.disconnectedSeats.has(1)).toBe(false);
    adapter.dispose();
  });

  it("keeps pending reconnect bound until a delayed receipt and retries the same statement", async () => {
    const { adapter, conn, host, session } = await pendingTerminalReconnect();
    await host.completeTerminalReconnectAfterAck(1, session as never);
    expect(host.pendingTerminalReconnectAcks.has(1)).toBe(true);
    expect(host.disconnectedSeats.has(1)).toBe(true);
    expect(host.terminalResultReceipts.has(1)).toBe(false);
    const first = (await conn.getSentMessages()).find((message) => (message as P2PMessage).type === "terminal_result") as
      Extract<P2PMessage, { type: "terminal_result" }>;

    await vi.advanceTimersByTimeAsync(5_000);
    await flushPromises();
    // The interval queues redelivery, which may enqueue terminal completion
    // behind itself. Drain the latest queue tail until no nested work replaced it.
    let deliveryTail: Promise<void>;
    do {
      deliveryTail = host.deliveryQueue;
      await deliveryTail;
    } while (deliveryTail !== host.deliveryQueue);
    const terminals = (await conn.getSentMessages()).filter((message) => (message as P2PMessage).type === "terminal_result") as
      Array<Extract<P2PMessage, { type: "terminal_result" }>>;
    expect(terminals).toHaveLength(2);
    expect(terminals[1].result).toEqual(first.result);

    await conn.simulateData({
      type: "terminal_result_receipt",
      result: first.result,
      authority: first.authority,
    });
    expect(host.terminalResultReceipts.has(1)).toBe(true);
    expect(host.pendingTerminalReconnectAcks.has(1)).toBe(false);
    expect(host.pendingReconnectSessions.has(1)).toBe(false);
    expect(host.disconnectedSeats.has(1)).toBe(false);
    adapter.dispose();
  });

  it("waits for a successful durable commit before sending a terminal receipt", async () => {
    const { adapter, conn, result, authority } = await terminalReadyGuest();
    expect((await adapter.getState()).objects[271].printing).toEqual(terminalPrinting);
    const commit = deferred<boolean>();
    terminalMocks.commitP2PTerminalResult.mockReturnValueOnce(commit.promise);

    await conn.simulateData({ type: "terminal_result", result, authority });
    await vi.waitFor(() => expect(terminalMocks.commitP2PTerminalResult).toHaveBeenCalledOnce());
    expect((await conn.getSentMessages()).some((message) => (message as P2PMessage).type === "terminal_result_receipt")).toBe(false);
    expect((adapter as unknown as { terminated: boolean }).terminated).toBe(false);

    commit.resolve(false);
    await flushPromises();
    expect((await conn.getSentMessages()).some((message) => (message as P2PMessage).type === "terminal_result_receipt")).toBe(false);
    expect((adapter as unknown as { terminated: boolean }).terminated).toBe(false);

    await conn.simulateData({ type: "terminal_result", result, authority });
    await vi.waitFor(async () => {
      expect(await conn.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "terminal_result_receipt",
        result,
        authority,
      }));
    });
    expect((adapter as unknown as { terminated: boolean }).terminated).toBe(true);
    adapter.dispose();
  });

  it("rejects the marked terminal commitment if only the marker was removed from delivery", async () => {
    const { adapter, conn, result, authority } = await terminalReadyGuest(true);
    try {
      expect((await adapter.getState()).objects[271].printing).toEqual({
        set_code: "m21", collector_number: "272",
      });
      const events = vi.fn();
      adapter.onEvent(events);
      await conn.simulateData({ type: "terminal_result", result, authority });
      await vi.waitFor(() => expect(events).toHaveBeenCalledWith({
        type: "terminalUnavailable", message: "P2P terminal result did not match the final state",
      }));
      expect(terminalMocks.commitP2PTerminalResult).not.toHaveBeenCalled();
    } finally {
      adapter.dispose();
    }
  });

  it("keeps the guest session alive when receipt send fails and retries on terminal redelivery", async () => {
    const { adapter, conn, result, authority } = await terminalReadyGuest();
    const session = (adapter as unknown as { session: { send: (message: P2PMessage) => Promise<boolean> } }).session;
    vi.spyOn(session, "send").mockImplementationOnce(async () => false);

    await conn.simulateData({ type: "terminal_result", result, authority });
    await flushPromises();
    expect((adapter as unknown as { terminated: boolean }).terminated).toBe(false);
    expect((await conn.getSentMessages()).some((message) => (message as P2PMessage).type === "terminal_result_receipt")).toBe(false);

    await conn.simulateData({ type: "terminal_result", result, authority });
    await vi.waitFor(async () => {
      expect((await conn.getSentMessages()).filter((message) => (message as P2PMessage).type === "terminal_result_receipt")).toHaveLength(1);
    });
    expect((adapter as unknown as { terminated: boolean }).terminated).toBe(true);
    adapter.dispose();
  });

  it("accepts host latency updates after the handshake and rejects invalid readings", async () => {
    const { adapter, conn } = await joinedGuest();
    const events = vi.fn();
    adapter.onEvent(events);
    await conn.simulateData({ type: "player_latencies", latencies: { 0: 0, 1: 42, 2: null } });
    expect(events).toHaveBeenCalledExactlyOnceWith({ type: "playerLatencies", latencies: { 0: 0, 1: 42, 2: null } });
    await conn.simulateData({ type: "player_latencies", latencies: { 1: -5 } });
    expect(events).toHaveBeenCalledTimes(1);
    adapter.dispose();
  });

  it("guest submission the host never answers rejects at the timeout instead of parking forever", async () => {
    const { adapter, conn } = await joinedGuest();

    // The host lease fence applies the action and then sends NOTHING: no
    // `state_update` (so no ack, no ledger entry, no redelivery sweep), and no
    // `action_rejected`/`action_failed` either. The channel stays open and
    // healthy — a liveness detector has nothing to find here.
    const stranded = adapter.submitAction({ type: "PassPriority" }, 1);
    let settled = false;
    void stranded.catch(() => {
      settled = true;
    });

    await vi.advanceTimersByTimeAsync(29_000);
    expect(settled).toBe(false);

    await vi.advanceTimersByTimeAsync(1_000);
    await expect(stranded).rejects.toMatchObject({
      code: "ACTION_OUTCOME_UNKNOWN",
      recoverable: true,
    });
    // The host is silent, not gone: nothing was sent after the action frame.
    expect((await conn.getSentMessages()).filter(
      (message) => (message as { type?: string }).type === "action",
    )).toHaveLength(1);
  });

  it("guest settles an action submission displaced by an interaction submission", async () => {
    const { adapter, conn } = await joinedGuest();

    // A draft match's between-games command is submitted beside the dispatch
    // queue, so it can overlap a queued submit and take the single slot.
    const displaced = adapter.submitAction({ type: "PassPriority" }, 1);
    const displacedId = await lastRequestId(conn, "action");
    const { pass_submission } = buildPassOffer();
    if (!pass_submission) throw new Error("Missing pass submission fixture");
    const displacing = adapter.submitInteraction(pass_submission, 1);
    const settled = vi.fn();
    void displacing.then(settled);

    await expect(displaced).rejects.toMatchObject({
      code: "ACTION_OUTCOME_UNKNOWN",
      recoverable: true,
    });

    // A reply to the displaced action cannot answer the interaction.
    await conn.simulateData({ type: "action_noop", requestId: displacedId });
    expect(settled).not.toHaveBeenCalled();
    await conn.simulateData({ type: "action_noop", requestId: await lastRequestId(conn, "interaction") });
    await expect(displacing).resolves.toEqual({ events: [], log_entries: [], delivery: "no-op" });
  });

  it("guest timeout from a settled submission never rejects a later, unrelated one", async () => {
    const { adapter, conn } = await joinedGuest();

    const first = adapter.submitAction({ type: "PassPriority" }, 1);
    const firstId = await lastRequestId(conn, "action");
    await conn.simulateData({ type: "action_noop", requestId: firstId });
    await expect(first).resolves.toEqual({ events: [], log_entries: [], delivery: "no-op" });

    // Sit just short of the FIRST submission's original 30s deadline, then park
    // a second submission. A timeout armed on park but cleared only in the
    // teardown helper survives the successful settle and fires below — against
    // a submission the host has had barely a second to answer.
    await vi.advanceTimersByTimeAsync(29_000);
    const second = adapter.submitInteraction({} as never, 1);
    await vi.advanceTimersByTimeAsync(2_000);

    await conn.simulateData({ type: "action_noop", requestId: await lastRequestId(conn, "interaction") });
    await expect(second).resolves.toEqual({ events: [], log_entries: [], delivery: "no-op" });
  });

  it("applies ambient state without resolving the action that the host later refuses", async () => {
    const { adapter, conn } = await joinedGuest();
    try {
      const events = vi.fn();
      adapter.onEvent(events);
      const failed = vi.fn();
      const settled = vi.fn();
      const pending = adapter.submitAction({ type: "PassPriority" }, 1);
      void pending.then(settled, failed);
      const requestId = await lastRequestId(conn, "action");
      const state = remoteState("opponent");
      await conn.simulateData({ type: "state_update", revision: 5, state, events: [], legalActions: [], autoPassRecommended: false });
      expect(await adapter.getState()).toEqual(state);
      expect(events).toHaveBeenCalledWith(expect.objectContaining({ type: "stateChanged" }));
      expect(settled).not.toHaveBeenCalled();
      expect(failed).not.toHaveBeenCalled();
      await conn.simulateData({ type: "action_failed", requestId, message: "refused" });
      await expect(pending).rejects.toThrow("refused");
      expect(settled).not.toHaveBeenCalled();
      expect(failed).toHaveBeenCalledOnce();
    } finally {
      adapter.dispose();
    }
  });

  it("publishes a guest emblem state update once across duplicate delivery", async () => {
    const { adapter, conn } = await joinedGuest();
    try {
      const updates: P2PAdapterEvent[] = [];
      adapter.onEvent((event) => {
        if (event.type === "stateChanged") updates.push(event);
      });
      const emblem = buildGameObject({
        id: 271,
        name: "Emblem",
        owner: 0,
        controller: 0,
        zone: "Command",
        is_emblem: true,
      });
      const state: GameState = {
        ...remoteState("emblem created"),
        objects: { [emblem.id]: emblem },
        command_zone: [emblem.id],
      };
      const events: GameEvent[] = [
        { type: "EmblemCreated", data: { player_id: emblem.owner, object_id: emblem.id } },
      ];
      const logEntries: GameLogEntry[] = [{
        seq: 1,
        turn: 1,
        phase: "PreCombatMain",
        category: "Special",
        segments: [
          { type: "PlayerName", value: { name: "Host", player_id: emblem.owner } },
          { type: "Text", value: " gets an emblem" },
        ],
        presentation: { importance: "Context", tone: "Positive", boundary: "None", visibility: "Public" },
      }];
      const frame: P2PMessage = {
        type: "state_update",
        revision: 5,
        state,
        events,
        logEntries,
        legalActions: [],
        autoPassRecommended: false,
      };

      await conn.simulateData(frame);
      expect(updates).toEqual([expect.objectContaining({
        type: "stateChanged",
        snapshot: expect.objectContaining({ state }),
        events,
        logEntries,
      })]);

      await conn.simulateData(frame);
      expect(updates).toHaveLength(1);
    } finally {
      adapter.dispose();
    }
  });

  it.each(["state_update", "state_withheld"] as const)(
    "receives %s recovery once, including stale receipts, without settling a successor",
    async (type) => {
      const { adapter, conn } = await joinedGuest();
      try {
        const updates: P2PAdapterEvent[] = [];
        adapter.onEvent((event) => updates.push(event));
        const pending = adapter.submitAction({ type: "PassPriority" }, 1);
        const requestId = await lastRequestId(conn, "action");
        const resolved = vi.fn();
        const rejected = vi.fn();
        void pending.then(resolved, rejected);
        const events: GameEvent[] = [{ type: "PriorityPassed", data: { player_id: 2 } }];
        const logEntries = [debugLogEntry("later")];
        const frame: P2PMessage = type === "state_update"
          ? {
            type, revision: 7, completedRequestId: requestId, state: remoteState("later"),
            events, logEntries, legalActions: [], autoPassRecommended: false,
          }
          : { type, revision: 7, completedRequestId: requestId };
        await conn.simulateData(frame);
        await vi.waitFor(() => expect(resolved).toHaveBeenCalledOnce());
        await expect(pending).resolves.toEqual(type === "state_withheld"
          ? { events: [], log_entries: [], delivery: "withheld" }
          : { events: [], log_entries: [], delivery: "advanced" });
        const state = await adapter.getState();
        const successor = adapter.submitAction({ type: "PassPriority" }, 1);
        const successorId = await lastRequestId(conn, "action", requestId);
        const successorResolved = vi.fn();
        void successor.then(successorResolved, rejected);
        await conn.simulateData(frame);
        expect(resolved).toHaveBeenCalledOnce();
        expect(successorResolved).not.toHaveBeenCalled();
        expect(updates.filter((event) => event.type === (type === "state_update" ? "stateChanged" : "stateDelivery")))
          .toEqual([expect.objectContaining(type === "state_update"
            ? { type: "stateChanged", events, logEntries }
            : { type: "stateDelivery", withheld: { revision: 7, reason: P2P_WITHHELD_REASON } })]);
        // Discard the old board/notice, not the completion carried alongside it.
        await conn.simulateData({ ...frame, revision: 6, completedRequestId: successorId });
        await vi.waitFor(() => expect(successorResolved).toHaveBeenCalledOnce());
        // An older notice is covered only by a delivered board: a state_update
        // delivered one at revision 7, a notice has not.
        await expect(successor).resolves.toEqual(type === "state_withheld"
          ? { events: [], log_entries: [], delivery: "withheld" }
          : { events: [], log_entries: [], delivery: "advanced" });
        expect(await adapter.getState()).toEqual(state);
        expect(await conn.getSentMessages()).toContainEqual({
          type: "state_ack", revision: 7, completedRequestId: successorId,
        });
        expect(rejected).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
      }
    },
  );

  describe("a correlated state_withheld completion is classified by the delivered board", () => {
    /** The command's own board. */
    const board = (requestId: number, revision: number): P2PMessage => ({
      type: "state_update", revision, requestId, state: remoteState(`board-${revision}`),
      events: [], logEntries: [], legalActions: [], autoPassRecommended: false,
    });
    /** A later board that also acknowledges an earlier command. */
    const laterBoard = (requestId: number, revision: number): P2PMessage => ({
      type: "state_update", revision, completedRequestId: requestId, state: remoteState(`later-${revision}`),
      events: [], logEntries: [], legalActions: [], autoPassRecommended: false,
    });

    it("keeps a notice older than the last notice withheld while no board covers it", async () => {
      const { adapter, conn } = await joinedGuest();
      try {
        const first = adapter.submitAction({ type: "PassPriority" }, 1);
        const firstId = await lastRequestId(conn, "action");
        await conn.simulateData({ type: "state_withheld", revision: 10, completedRequestId: firstId });
        await expect(first).resolves.toEqual({ events: [], log_entries: [], delivery: "withheld" });
        const second = adapter.submitAction({ type: "PassPriority" }, 1);
        const secondId = await lastRequestId(conn, "action", firstId);
        // Revision 9 is below the cached notice, yet the guest still holds only its earlier board.
        await conn.simulateData({ type: "state_withheld", revision: 9, completedRequestId: secondId });
        await expect(second).resolves.toEqual({ events: [], log_entries: [], delivery: "withheld" });
      } finally {
        adapter.dispose();
      }
    });

    it("recognises a notice older than a delivered board as already covered", async () => {
      const { adapter, conn } = await joinedGuest();
      try {
        const first = adapter.submitAction({ type: "PassPriority" }, 1);
        const firstId = await lastRequestId(conn, "action");
        await conn.simulateData(board(firstId, 9));
        await expect(first).resolves.toEqual({ events: [], log_entries: [] });
        const second = adapter.submitAction({ type: "PassPriority" }, 1);
        const secondId = await lastRequestId(conn, "action", firstId);
        await conn.simulateData({ type: "state_withheld", revision: 8, completedRequestId: secondId });
        await expect(second).resolves.toEqual({ events: [], log_entries: [] });
      } finally {
        adapter.dispose();
      }
    });

    it("recognises a notice at the delivered board's own revision as already covered", async () => {
      const { adapter, conn } = await joinedGuest();
      try {
        const first = adapter.submitAction({ type: "PassPriority" }, 1);
        const firstId = await lastRequestId(conn, "action");
        await conn.simulateData(board(firstId, 9));
        await first;
        const second = adapter.submitAction({ type: "PassPriority" }, 1);
        const secondId = await lastRequestId(conn, "action", firstId);
        await conn.simulateData({ type: "state_withheld", revision: 9, completedRequestId: secondId });
        await expect(second).resolves.toEqual({ events: [], log_entries: [] });
      } finally {
        adapter.dispose();
      }
    });

    it("keeps a dropped older board withheld when only a notice, not a board, advanced the cached revision", async () => {
      const { adapter, conn } = await joinedGuest();
      try {
        const first = adapter.submitAction({ type: "PassPriority" }, 1);
        const firstId = await lastRequestId(conn, "action");
        await conn.simulateData(board(firstId, 5));
        await first;
        const second = adapter.submitAction({ type: "PassPriority" }, 1);
        const secondId = await lastRequestId(conn, "action", firstId);
        await conn.simulateData({ type: "state_withheld", revision: 7, completedRequestId: secondId });
        await second;
        const third = adapter.submitAction({ type: "PassPriority" }, 1);
        const thirdId = await lastRequestId(conn, "action", secondId);
        // Revision 6 is below the cached notice, yet this guest holds only board 5.
        await conn.simulateData(board(thirdId, 6));
        await expect(third).resolves.toEqual({ events: [], log_entries: [], delivery: "withheld" });
      } finally {
        adapter.dispose();
      }
    });

    it("settles a command answered by a later board as advanced, with the later board cached", async () => {
      const { adapter, conn } = await joinedGuest();
      try {
        const first = adapter.submitAction({ type: "PassPriority" }, 1);
        const firstId = await lastRequestId(conn, "action");
        await conn.simulateData(laterBoard(firstId, 9));
        await expect(first).resolves.toEqual({ events: [], log_entries: [], delivery: "advanced" });
        expect(JSON.stringify((await adapter.getSnapshot()).state)).toContain("later-9");
      } finally {
        adapter.dispose();
      }
    });

    it("settles a command as exact when its own board arrives, and as advanced when a newer board is already delivered", async () => {
      const { adapter, conn } = await joinedGuest();
      try {
        const first = adapter.submitAction({ type: "PassPriority" }, 1);
        const firstId = await lastRequestId(conn, "action");
        await conn.simulateData(board(firstId, 9));
        await expect(first).resolves.toEqual({ events: [], log_entries: [] });
        const second = adapter.submitAction({ type: "PassPriority" }, 1);
        const secondId = await lastRequestId(conn, "action", firstId);
        // The command's own view arrives after a newer board was delivered: dropped, and not its pair.
        await conn.simulateData(board(secondId, 8));
        await expect(second).resolves.toEqual({ events: [], log_entries: [], delivery: "advanced" });
        const third = adapter.submitAction({ type: "PassPriority" }, 1);
        const thirdId = await lastRequestId(conn, "action", secondId);
        // A dropped view at the delivered board's own revision is that board.
        await conn.simulateData(board(thirdId, 9));
        await expect(third).resolves.toEqual({ events: [], log_entries: [] });
      } finally {
        adapter.dispose();
      }
    });

    it("keeps a newer notice withheld after a board", async () => {
      const { adapter, conn } = await joinedGuest();
      try {
        const first = adapter.submitAction({ type: "PassPriority" }, 1);
        const firstId = await lastRequestId(conn, "action");
        await conn.simulateData(board(firstId, 9));
        await first;
        const second = adapter.submitAction({ type: "PassPriority" }, 1);
        const secondId = await lastRequestId(conn, "action", firstId);
        await conn.simulateData({ type: "state_withheld", revision: 10, completedRequestId: secondId });
        await expect(second).resolves.toEqual({ events: [], log_entries: [], delivery: "withheld" });
      } finally {
        adapter.dispose();
      }
    });
  });

  it("ignores foreign, missing and duplicate completion ids while retaining the successor's timeout", async () => {
    const { adapter, conn } = await joinedGuest();
    try {
      const first = adapter.submitAction({ type: "PassPriority" }, 1);
      const firstId = await lastRequestId(conn, "action");
      await conn.simulateData({ type: "action_noop", requestId: firstId });
      await first;
      const next = adapter.submitAction({ type: "PassPriority" }, 1);
      const nextId = await lastRequestId(conn, "action", firstId);
      const settled = vi.fn();
      void next.then(settled, settled);
      const events = vi.fn();
      adapter.onEvent(events);
      await conn.simulateData({ type: "action_noop", requestId: firstId });
      await conn.simulateData({ type: "action_failed", requestId: firstId, message: "old failure" });
      await conn.simulateData({ type: "action_rejected", requestId: nextId + 1, rejection: {
        code: "invalid_action", disposition: "invalid", message: "foreign rejection", related_object_ids: [],
      } });
      await conn.simulateData({ type: "state_withheld", revision: 7 });
      await conn.simulateData({ type: "state_withheld", revision: 8, requestId: nextId + 1 });
      expect(settled).not.toHaveBeenCalled();
      expect(events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "operationFailed" }));
      await conn.simulateData({ type: "action_failed", message: "Unattributed operation failed" });
      expect(events).toHaveBeenCalledWith({ type: "operationFailed", message: "Unattributed operation failed" });
      expect(settled).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(30_000);
      await expect(next).rejects.toThrow("The host did not answer this action in time");
      const retry = adapter.submitAction({ type: "PassPriority" }, 1);
      const retryId = await lastRequestId(conn, "action", nextId);
      const retrySettled = vi.fn();
      void retry.then(retrySettled);
      await conn.simulateData({ type: "action_noop", requestId: nextId });
      expect(retrySettled).not.toHaveBeenCalled();
      await conn.simulateData({ type: "action_noop", requestId: retryId });
      await expect(retry).resolves.toEqual({ events: [], log_entries: [], delivery: "no-op" });
    } finally {
      adapter.dispose();
    }
  });

  it("rejects a disposed slot instead of allowing a later host completion to resolve it", async () => {
    const { adapter, conn } = await joinedGuest();
    const pending = adapter.submitAction({ type: "PassPriority" }, 1);
    const requestId = await lastRequestId(conn, "action");
    const settled = vi.fn();
    void pending.then(settled, settled);
    adapter.dispose();
    await expect(pending).rejects.toThrow("Adapter disposed");
    await conn.simulateData({ type: "action_noop", requestId });
    await vi.advanceTimersByTimeAsync(30_000);
    expect(settled).toHaveBeenCalledOnce();
  });

  it("guest preserves a structured stale engine rejection from the host", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();

    const stale = adapter.submitAction(
      { type: "ReorderHand", data: { order: [1, 2, 3] } } as unknown as GameAction,
      1,
    );
    await conn.simulateData({
      type: "action_rejected",
      requestId: await lastRequestId(conn, "action"),
      rejection: {
        code: "stale_action",
        disposition: "stale",
        message: "Engine error: ReorderHand no longer matches the hand",
        related_object_ids: [1],
      },
    });
    await expect(stale).rejects.toMatchObject({
      code: "STALE_ACTION",
      recoverable: false,
      rejection: expect.objectContaining({ related_object_ids: [1] }),
    });

    // A genuine rejection must still surface as a recoverable ACTION_REJECTED.
    const real = adapter.submitAction({ type: "PassPriority" }, 1);
    const realId = await lastRequestId(conn, "action", 1);
    await conn.simulateData({
      type: "action_rejected",
      requestId: realId,
      rejection: {
        code: "invalid_action",
        disposition: "invalid",
        message: "Engine error: Something genuinely wrong",
        related_object_ids: [],
      },
    });
    await expect(real).rejects.toMatchObject({
      code: "ACTION_REJECTED",
      recoverable: true,
    });
  });

  it.each(["action_failed", "action_rejected"] as const)("preserves the guest session after unsolicited %s", async (type) => {
    const { adapter, conn } = await joinedGuest();
    const events = vi.fn();
    adapter.onEvent(events);
    await conn.simulateData(type === "action_failed"
      ? { type, message: "Operation declined" }
      : { type, rejection: { code: "invalid_action", disposition: "invalid", message: "Operation declined", related_object_ids: [] } });
    expect(events).toHaveBeenCalledWith(expect.objectContaining({ type: "operationFailed" }));
    expect(events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "error" }));
    const next = adapter.submitAction({ type: "PassPriority" }, 1);
    await conn.simulateData({ type: "action_noop", requestId: await lastRequestId(conn, "action") });
    await expect(next).resolves.toEqual({ events: [], log_entries: [], delivery: "no-op" });
    adapter.dispose();
  });

  it("guest rejects a malformed rejection DTO without exposing its arbitrary message", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();

    const pending = adapter.submitAction({ type: "PassPriority" }, 1);
    await conn.simulateData({
      type: "action_rejected",
      requestId: await lastRequestId(conn, "action"),
      rejection: { message: "untrusted host payload" },
    } as never);
    await expect(pending).rejects.toMatchObject({
      code: "ACTION_REJECTED",
      message: "Host sent an invalid action rejection",
      rejection: undefined,
    });

    await conn.simulateData({ type: "action_failed", message: "Match concession unavailable" });
    await conn.simulateData({ type: "action_rejected", rejection: { message: "untrusted" } } as never);
    expect(emitted).toHaveBeenCalledWith({ type: "operationFailed", message: "Match concession unavailable" });
    expect(emitted).toHaveBeenCalledWith({ type: "operationFailed", message: "Host sent an invalid action rejection" });
  });

  it("guest snapshots stay coherent and strictly ordered across successive state updates", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    await adapter.initialize();

    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });

    /** One inbound host update carrying a state and the legal actions derived from it. */
    const pushUpdate = (label: string, actions: GameAction[]) =>
      conn.simulateData({
        type: "state_update",
        state: remoteState(label),
        events: [],
        legalActions: actions,
        autoPassRecommended: false,
        manaPaymentShortcutActions: [],
      });

    const passPriority = [{ type: "PassPriority" }] as unknown as GameAction[];
    const decideOptional = [
      { type: "DecideOptionalEffect", data: { accept: true } },
    ] as unknown as GameAction[];

    await pushUpdate("first", passPriority);
    const first = await adapter.getSnapshot();

    // Coherence: the pair in a snapshot is the pair that arrived together.
    expect((first.state as unknown as { label: string }).label).toBe("first");
    expect(first.legalResult.actions).toEqual(passPriority);

    // And the un-paired reads are served from that SAME cached snapshot, so they
    // cannot straddle two updates the way two independent fields could.
    expect(await adapter.getState()).toBe(first.state);
    expect(await adapter.getLegalActions()).toBe(first.legalResult);

    await pushUpdate("second", decideOptional);
    const second = await adapter.getSnapshot();

    // The second update replaces BOTH halves together — never one without the
    // other. A `state:"second"` paired with the first update's `PassPriority`
    // actions is precisely the mixed pair that softlocked the host.
    expect((second.state as unknown as { label: string }).label).toBe("second");
    expect(second.legalResult.actions).toEqual(decideOptional);

    // Strictly increasing stamps let the store's gate order these commits.
    expect(second.seq).toBeGreaterThan(first.seq);
  });

  it("accepts guest state and outbound actions only from the current authenticated session", async () => {
    const { peer } = createFakePeer();
    const firstConn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      firstConn as unknown as DataConnection,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      true,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();
    await firstConn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: remoteState("first-session"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();

    const pendingFirstSessionAction = adapter.submitAction({ type: "PassPriority" }, 1);

    const secondConn = new FakeDataConnection();
    (adapter as unknown as { attachSession(conn: DataConnection): void }).attachSession(
      secondConn as unknown as DataConnection,
    );
    await expect(pendingFirstSessionAction).rejects.toThrow(
      "Host disconnected while submitting an action",
    );
    emitted.mockClear();

    await firstConn.simulateData({
      type: "state_update",
      state: remoteState("stale-state"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await firstConn.simulateData({
      type: "reconnect_ack",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 2,
      state: remoteState("stale-ack"),
      playerNames: {},
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    firstConn.simulateClose();
    await secondConn.simulateData({
      type: "state_update",
      state: remoteState("pre-ack"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await secondConn.simulateData({ type: "action_noop" });
    await secondConn.simulateData({ type: "action_rejected", reason: "stale response" });
    await secondConn.simulateData({ type: "mana_payment_preview", requestId: 1, sourceIds: [] });
    await secondConn.simulateData({ type: "terminal_result" } as never);
    await secondConn.simulateData({ type: "player_disconnected", playerId: 1 });

    expect(((await adapter.getState()) as unknown as { label: string }).label).toBe("first-session");
    expect(emitted).not.toHaveBeenCalled();
    await expect(adapter.submitAction({ type: "PassPriority" }, 1)).rejects.toThrow(
      "Not yet assigned a player ID",
    );
    await expect(adapter.submitInteraction({} as never, 1)).rejects.toThrow(
      "Not yet assigned a player ID",
    );
    await expect(adapter.previewManaPayment({ type: "PassPriority" }, 1)).rejects.toThrow(
      "Not yet assigned a player ID",
    );
    adapter.sendConcede();
    adapter.sendMatchConcede();
    expect(await secondConn.getSentMessages()).toEqual([]);

    await secondConn.simulateData({
      type: "reconnect_ack",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 3,
      state: remoteState("second-session"),
      playerNames: {},
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    expect(((await adapter.getState()) as unknown as { label: string }).label).toBe("second-session");

    const action = adapter.submitAction({ type: "PassPriority" }, 3);
    await flushPromises();
    expect((await secondConn.getSentMessages()).some(
      (message) => (message as { type?: string; senderPlayerId?: number }).type === "action"
        && (message as { senderPlayerId?: number }).senderPlayerId === 3,
    )).toBe(true);
    await secondConn.simulateData({ type: "action_noop", requestId: await lastRequestId(secondConn, "action") });
    await expect(action).resolves.toEqual({ events: [], log_entries: [], delivery: "no-op" });

    const interaction = adapter.submitInteraction({} as never, 3);
    await flushPromises();
    expect((await secondConn.getSentMessages()).some(
      (message) => (message as { type?: string; senderPlayerId?: number }).type === "interaction"
        && (message as { senderPlayerId?: number }).senderPlayerId === 3,
    )).toBe(true);
    await secondConn.simulateData({ type: "action_noop", requestId: await lastRequestId(secondConn, "interaction") });
    await expect(interaction).resolves.toEqual({ events: [], log_entries: [], delivery: "no-op" });

    const preview = adapter.previewManaPayment({ type: "PassPriority" }, 3);
    await flushPromises();
    expect((await secondConn.getSentMessages()).some(
      (message) => (message as { type?: string; requestId?: number }).type === "preview_mana_payment"
        && (message as { requestId?: number }).requestId === 1,
    )).toBe(true);
    await secondConn.simulateData({ type: "mana_payment_preview", requestId: 1, sourceIds: [] });
    await expect(preview).resolves.toEqual([]);

    adapter.sendConcede();
    adapter.sendMatchConcede();
    adapter.sendMatchConcede();
    await flushPromises();
    const messages = await secondConn.getSentMessages();
    expect(messages.map((message) => (message as { type?: string }).type)).toEqual(
      expect.arrayContaining(["action", "interaction", "preview_mana_payment"]),
    );
    expect(messages.filter((message) => (message as { type?: string }).type === "concede"))
      .toHaveLength(1);
    expect(messages.filter((message) => (message as { type?: string }).type === "match_concede"))
      .toHaveLength(1);

    secondConn.simulateClose();
    const thirdConn = new FakeDataConnection();
    (adapter as unknown as { attachSession(conn: DataConnection): void }).attachSession(
      thirdConn as unknown as DataConnection,
    );
    await thirdConn.simulateData({
      type: "reconnect_ack",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 3,
      state: remoteState("third-session"),
      playerNames: {},
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    adapter.sendMatchConcede();
    await flushPromises();
    expect((await thirdConn.getSentMessages()).some(
      (message) => (message as { type?: string }).type === "match_concede",
    )).toBe(true);
  });

  it("stops guest reconnect attempts when disposed during backoff", async () => {
    const { peer } = createFakePeer();
    const connect = vi.fn();
    const reconnectPeer = { ...peer, connect };
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      reconnectPeer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    await adapter.initialize();

    const setupRejection = expect(adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
      message: HOST_DISCONNECTED_BEFORE_SETUP,
    });
    conn.simulateClose();
    await setupRejection;
    adapter.dispose();
    await vi.advanceTimersByTimeAsync(1_000);

    expect(connect).not.toHaveBeenCalled();
  });

  it("stops an unauthenticated guest reconnecting after host_left", async () => {
    const { peer } = createFakePeer();
    const connect = vi.fn();
    const reconnectPeer = { ...peer, connect };
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      reconnectPeer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();
    const setupRejection = expect(adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
      message: "Host left",
    });

    await conn.simulateData({ type: "host_left", reason: "Host left" });
    await setupRejection;
    expect(conn.open).toBe(false);
    expect(emitted).toHaveBeenCalledWith({ type: "gameOver", winner: null, reason: "Host left" });
    adapter.sendConcede();
    const sentAfterTerminal = await conn.getSentMessages();
    expect(sentAfterTerminal.some((message) =>
      (message as { type?: string }).type === "concede"
      || (message as { type?: string }).type === "match_concede",
    )).toBe(false);
    await vi.advanceTimersByTimeAsync(1_000);

    expect(connect).not.toHaveBeenCalled();
  });

  it("closes a reconnect transport if disposed before its open continuation", async () => {
    const { peer } = createFakePeer();
    const reconnectConn = new FakeOpenableConnection();
    const connect = vi.fn(() => reconnectConn as unknown as DataConnection);
    const reconnectPeer = { ...peer, connect };
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      reconnectPeer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
      "seat-token",
    );
    await adapter.initialize();

    conn.simulateClose();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(connect).toHaveBeenCalledOnce();
    // The reconnect dial must carry the same options as the initial join.
    // Without `reliable: true` PeerJS builds the channel `ordered: false`, and
    // the guest's revision guards drop reordered frames rather than
    // resequencing them.
    expect(connect).toHaveBeenCalledWith("host-peer", PEER_CONNECT_OPTIONS);

    adapter.dispose();
    reconnectConn.fireOpen();
    await flushPromises();

    expect(reconnectConn.open).toBe(false);
    expect(await reconnectConn.getSentMessages()).toEqual([]);
  });

  it("commits each terminal result to the recipient's filtered final state", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const hostState = {
      players: [],
      objects: { 7: { name: "Secret Hand Card" } },
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    const guestState = {
      players: [],
      objects: { 7: { name: "Hidden Card" } },
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: (playerId: number) => Promise<unknown>) => void;
    }).mockImplementation(async (playerId: number) => ({
      state: playerId === 1 ? guestState : hostState,
      actions: [],
      autoPassRecommended: false,
    }));

    await (adapter as unknown as {
      commitTerminalIfComplete: (snapshot: unknown, revision: number) => Promise<void>;
    }).commitTerminalIfComplete({
      state: hostState,
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 42,
    }, 42);

    const terminal = (await guest.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "terminal_result",
    ) as { type: "terminal_result"; result: { recipient: number; finalStateCommitment: string } } | undefined;
    expect(terminal?.result.recipient).toBe(1);
    expect(terminal?.result.finalStateCommitment).toBe(
      await p2pFinalStateCommitment(guestState),
    );
    expect(terminal?.result.finalStateCommitment).not.toBe(
      await p2pFinalStateCommitment(hostState),
    );
    adapter.dispose();
  });

  it("redelivers a recipient-bound terminal result after a guest reconnects", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    const setup = (await guest.getSentMessages()).find(
      (message): message is { type: "game_setup"; playerToken: string } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "game_setup",
    );
    const terminalState = {
      players: [],
      objects: { 7: { name: "Hidden Card" } },
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState;
    (mockGetViewerSnapshot as unknown as { mockResolvedValue: (value: unknown) => void }).mockResolvedValue({
      state: terminalState,
      actions: [],
      autoPassRecommended: false,
    });
    await (adapter as unknown as {
      commitTerminalIfComplete: (snapshot: unknown, revision: number) => Promise<void>;
    }).commitTerminalIfComplete({
      state: terminalState,
      legalResult: { actions: [], autoPassRecommended: false },
      seq: 42,
    }, 42);

    guest.simulateClose();
    const reconnect = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: setup!.playerToken,
    });
    await vi.waitFor(async () => {
      const messages = await reconnect.getSentMessages();
      expect(messages.some((message) =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "terminal_result")).toBe(true);
    });
    const messages = await reconnect.getSentMessages();
    const ackIndex = messages.findIndex((message) =>
      typeof message === "object"
      && message !== null
      && (message as { type?: string }).type === "reconnect_ack");
    const terminal = messages.find(
      (message): message is { type: "terminal_result"; result: { recipient: number; finalStateCommitment: string } } =>
        typeof message === "object"
        && message !== null
        && (message as { type?: string }).type === "terminal_result",
    );
    expect(ackIndex).toBeGreaterThanOrEqual(0);
    expect(messages.indexOf(terminal!)).toBeGreaterThan(ackIndex);
    expect(terminal?.result.recipient).toBe(1);
    expect(terminal?.result.finalStateCommitment).toBe(
      await p2pFinalStateCommitment(terminalState),
    );
    adapter.dispose();
  });

  describe("seats under Tournament loop detection", () => {
    const AI_KIND = { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } } as const;
    const EMPTY_DECK = { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } } as const;

    /** Seats an AI at `seatIndex`, as the engine's seat reducer does. */
    async function seatAi(adapter: P2PHostAdapter, seatIndex: number) {
      mocks.applySeatMutation.mockImplementationOnce(async (stateJson: string) => {
        const state = JSON.parse(stateJson) as { seats: unknown[] };
        state.seats[seatIndex] = AI_KIND;
        return {
          state,
          delta: {
            mutatedSeats: [seatIndex], invalidatedTokens: [], removedAi: [],
            newAi: [[seatIndex, "Medium", { main_deck: [], sideboard: [], commander: [] }]],
            renumbering: null, nowStarted: false,
          },
        } as unknown as Awaited<ReturnType<typeof mocks.applySeatMutation>>;
      });
      await adapter.applySeatMutation({ type: "SetKind", data: { seatIndex, kind: AI_KIND } });
    }

    /** Presses Start as the lobby does. */
    function pressStart(adapter: P2PHostAdapter) {
      adapter.startNow();
      return adapter.startPregameGame();
    }

    it.each([
      ["en", "A player left while the game was starting"],
      ["de", "Ein Spieler hat das Spiel während des Starts verlassen"],
    ] as const)("refuses a start when a guest's disconnect empties a seat after Start was pressed (%s)", async (language, message) => {
      const { adapter, emitConnection } = makeHost(5);
      await adapter.initialize();
      const guestA = await joinGuest(emitConnection, EMPTY_DECK);
      await seatAi(adapter, 2);
      await seatAi(adapter, 4);
      await joinGuest(emitConnection, EMPTY_DECK);
      expect(adapter.getPlayerSlots().map((slot) => slot.kind.type))
        .toEqual(["HostHuman", "JoinedHuman", "Ai", "JoinedHuman", "Ai"]);

      i18n.addResourceBundle("de", "multiplayer", deMultiplayer, true, true);
      await i18n.changeLanguage(language);
      try {
        guestA.simulateClose();
        await expect(pressStart(adapter)).rejects.toMatchObject({ code: "P2P_ERROR", message, recoverable: false });
      } finally {
        await i18n.changeLanguage("en");
      }

      expect(mockInitializeHostGame).not.toHaveBeenCalled();
      adapter.dispose();
    });

    it("starts a full room pressed at once", async () => {
      const { adapter, emitConnection } = makeHost(3);
      await adapter.initialize();
      await joinGuest(emitConnection, EMPTY_DECK);
      await seatAi(adapter, 2);

      await expect(pressStart(adapter)).resolves.toBeDefined();
      expect(mockInitializeHostGame).toHaveBeenCalledOnce();
      adapter.dispose();
    });

    it("starts with the archenemy the seat reducer moved when an open seat was removed", async () => {
      const { adapter, emitConnection } = makeHost(4, 5_000, {
        ...commanderConfig(), format: "Archenemy", archenemy_player: 3,
      });
      await adapter.initialize();
      await joinGuest(emitConnection, EMPTY_DECK);
      await joinGuest(emitConnection, EMPTY_DECK);
      mocks.applySeatMutation.mockImplementationOnce(async (stateJson: string) => {
        const state = JSON.parse(stateJson) as { seats: unknown[]; tokens: string[]; format: FormatConfig };
        expect(state.format.archenemy_player).toBe(3);
        state.seats.pop();
        state.tokens.pop();
        state.format.archenemy_player = 2;
        return {
          state,
          delta: {
            mutatedSeats: [], invalidatedTokens: [], removedAi: [], newAi: [],
            renumbering: { removedIndex: 3, remapping: [] }, nowStarted: false,
          },
        } as unknown as Awaited<ReturnType<typeof mocks.applySeatMutation>>;
      });
      await adapter.applySeatMutation({ type: "Remove", data: { seatIndex: 3 } });

      await pressStart(adapter);
      const [, format] = mockInitializeHostGame.mock.calls[0] as unknown as [unknown, FormatConfig];
      expect(format.archenemy_player).toBe(2);
      adapter.dispose();
    });

    const guestDeckNamed = (card: string) =>
      ({ type: "guest_deck", deckData: { player: { main_deck: [card], sideboard: [] } } }) as const;

    /** The host's last save, with the parts keyed by seat. */
    function lastSave() {
      const saves = persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<[string, {
        playerTokens: Record<number, string>;
        guestDecks: Record<number, { main_deck: string[] }>;
        nativeSession: { playerTokens: Record<number, string> };
      }]>;
      return saves.at(-1)![1];
    }

    /**
     * A four-seat desktop Archenemy lobby with an AI at seat 1 and the picked archenemy, a
     * guest, at seat 2. The next guest takes seat 3; then the host can open and remove seat 1,
     * which puts that next guest at the pick's old number.
     */
    async function archenemyLobby() {
      const { adapter, emitConnection } = makeNativeHost(4, { gameId: "reseat", roomCode: "ABCDE" }, {
        ...commanderConfig(), format: "Archenemy", archenemy_player: 2,
      });
      nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
      nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT);
      for (const playerId of [2, 3]) {
        nativeWebSocketMocks.initializePregame.mockResolvedValueOnce({
          ...NATIVE_GUEST_ATTACHMENT, playerId, playerToken: `native-guest-${playerId}`,
        });
      }
      type Lobby = { seats: Array<{ type: string; data?: unknown }>; tokens: string[]; format: FormatConfig };
      const reduceOnce = (
        edit: (state: Lobby) => void,
        remapping?: Array<[number, number]>,
        until: Promise<void> = Promise.resolve(),
      ) =>
        mocks.applySeatMutation.mockImplementationOnce(async (stateJson: string) => {
          await until;
          const state = JSON.parse(stateJson) as Lobby;
          edit(state);
          return {
            state,
            delta: {
              mutatedSeats: [], invalidatedTokens: [], removedAi: [], newAi: [],
              renumbering: remapping ? { removedIndex: 1, remapping } : null, nowStarted: false,
            },
          } as unknown as Awaited<ReturnType<typeof mocks.applySeatMutation>>;
        });
      const setSeatOne = (kind: SeatKind) => {
        reduceOnce((state) => { state.seats[1] = kind; });
        return adapter.applySeatMutation({ type: "SetKind", data: { seatIndex: 1, kind } });
      };

      await adapter.initialize();
      await setSeatOne({ type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } });
      const join = (seat: number) => joinGuest(emitConnection, guestDeckNamed(`deck-${seat}`));
      const first = await join(2);
      await vi.waitFor(() => expect(mocks.evaluateDeckFormatGate).toHaveBeenCalledTimes(1));
      const openSeatOne = () => setSeatOne({ type: "WaitingHuman" });

      /** Removes the opened seat 1. The seat reducer answers once `until` settles. */
      const removeSeatOne = (until?: Promise<void>) => {
        reduceOnce((state) => {
          state.seats.splice(1, 1);
          state.tokens.splice(1, 1);
          state.format.archenemy_player = 1;
        }, [[2, 1], [3, 2]], until);
        return adapter.applySeatMutation({ type: "Remove", data: { seatIndex: 1 } });
      };
      return { adapter, first, joinSecond: () => join(3), openSeatOne, removeSeatOne };
    }

    it("starts a desktop Archenemy game after removing an open seat moves the seated guests", async () => {
      const { adapter, first, joinSecond, openSeatOne, removeSeatOne } = await archenemyLobby();
      const guests = [first, await joinSecond()];
      await openSeatOne();
      await removeSeatOne();
      expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenLastCalledWith({ type: "Remove", data: { seatIndex: 1 } });

      const start = pressStart(adapter);
      await vi.waitFor(() => expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenLastCalledWith({ type: "Start" }));
      // `GameStarted` names each client's new seat before it reports the first view.
      const board = { ...remoteState("started"), format_config: { ...commanderConfig(), archenemy_player: 1 } };
      const snapshot: EngineSnapshot = {
        state: board as GameState, legalResult: { actions: [], autoPassRecommended: false }, seq: 1,
      };
      const clients = vi.mocked(WebSocketAdapter).mock.results.slice(-3).map((result) => result.value as object);
      const reports = nativeWebSocketMocks.onEvent.mock.calls.map(([listener]) => listener as (event: WsAdapterEvent) => void);
      expect(reports).toHaveLength(3);
      clients.forEach((client, seat) => {
        Object.defineProperty(client, "playerId", { value: seat });
        reports[seat]({ type: "stateChanged", snapshot, events: [], serverRevision: 1 });
      });
      await start;

      for (const [index, guest] of guests.entries()) {
        await vi.waitFor(async () => expect(await guest.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "game_setup",
          assignedPlayerId: index + 1,
          state: expect.objectContaining({ format_config: expect.objectContaining({ archenemy_player: 1 }) }),
        })));
      }
      expect(lastSave().nativeSession.playerTokens).toEqual({
        0: "native-host-token", 1: "native-guest-2", 2: "native-guest-3",
      });
      adapter.dispose();
    });

    it.each([
      ["without a start", []],
      ["before Start is pressed", ["drop", "start"]],
      ["after Start is pressed", ["start", "drop"]],
    ] as const)("frees a moved guest's own seat when they drop during a removal, %s", async (_when, order) => {
      const { adapter, first, joinSecond, openSeatOne, removeSeatOne } = await archenemyLobby();
      await joinSecond();
      await openSeatOne();
      const survivor = lastSave().playerTokens[3];
      let resume!: () => void;
      const calls = mocks.applySeatMutation.mock.calls.length;
      const removal = removeSeatOne(new Promise<void>((resolve) => { resume = resolve; }));
      await vi.waitFor(() => expect(mocks.applySeatMutation).toHaveBeenCalledTimes(calls + 1));

      let start: Promise<void> | undefined;
      for (const step of order.length ? order : ["drop"]) {
        if (step === "drop") first.simulateClose();
        else start = expect(pressStart(adapter)).rejects.toThrow("A player left while the game was starting");
      }
      resume();
      await removal;
      await start;

      // The guest that left sat at seat 2, which is seat 1 once the removal lands.
      const reopened = { type: "SetKind", data: { seatIndex: 1, kind: { type: "WaitingHuman" } } };
      await vi.waitFor(() => expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenLastCalledWith(reopened));
      await vi.waitFor(() => expect(lastSave().nativeSession.playerTokens).toEqual({
        0: "native-host-token", 2: "native-guest-3",
      }));
      expect(nativeWebSocketMocks.sendSeatMutation).not.toHaveBeenCalledWith({ type: "Start" });
      expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual(["HostHuman", "WaitingHuman", "JoinedHuman"]);
      expect(lastSave().playerTokens[1]).toBeUndefined();
      expect(lastSave().playerTokens[2]).toBe(survivor);
      expect(lastSave().guestDecks).toEqual({ 2: expect.objectContaining({ main_deck: ["deck-3"] }) });
      // The stand-in socket keeps the number it first attached with: the host's and the survivor's stay open.
      expect([...nativeWebSocketMocks.openSockets].sort()).toEqual([0, 3]);
      adapter.dispose();
    });

    it("refuses a desktop start when a guest drops just before it is sent", async () => {
      const { adapter, first, joinSecond, openSeatOne, removeSeatOne } = await archenemyLobby();
      await joinSecond();
      await openSeatOne();
      await removeSeatOne();
      const slots = ["HostHuman", "JoinedHuman", "JoinedHuman"];
      await vi.waitFor(() => expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual(slots));
      const projected = deferred<void>();
      const calls = mockProjectSeatView.mock.calls.length;
      mockProjectSeatView.mockImplementationOnce(async (stateJson: string) => {
        await projected.promise;
        return projectSeatViewFromState(stateJson);
      });

      const start = expect(pressStart(adapter)).rejects.toThrow("A player left while the game was starting");
      await vi.waitFor(() => expect(mockProjectSeatView.mock.calls.length).toBe(calls + 1));
      first.simulateClose();
      projected.resolve();
      await start;

      expect(nativeWebSocketMocks.sendSeatMutation).not.toHaveBeenCalledWith({ type: "Start" });
      slots[1] = "WaitingHuman";
      await vi.waitFor(() => expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual(slots));
      adapter.dispose();
    });

    it("refuses a browser start when a guest drops during the Horde seating query", async () => {
      const { adapter, emitConnection } = makeHost(3, undefined, { ...commanderConfig(), format: "Horde" });
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, EMPTY_DECK);
      await seatAi(adapter, 2);
      const seating = deferred<{ roster_size: number; anchor: number }>();
      const query = vi.fn(() => seating.promise);
      Object.assign((adapter as unknown as { wasm: object }).wasm, { query });

      const start = expect(pressStart(adapter)).rejects.toThrow("A player left while the game was starting");
      await vi.waitFor(() => expect(query).toHaveBeenCalledOnce());
      guest.simulateClose();
      seating.resolve({ roster_size: 1, anchor: 2 });
      await start;

      expect(mockInitializeHostGame).not.toHaveBeenCalled();
      adapter.dispose();
    });

    it.each(["installs the game", "reads the guests' first views"])("frees a guest's seat when they drop while the engine %s, and starts again with a new guest", async (step) => {
      const { adapter, emitConnection } = makeHost(3);
      const events = vi.fn();
      adapter.onEvent(events);
      await adapter.initialize();
      const leaver = await joinGuest(emitConnection, EMPTY_DECK);
      const stayer = await joinGuest(emitConnection, EMPTY_DECK);
      const released = deferred<void>();
      const held = step === "installs the game" ? mockInitializeHostGame : mocks.getViewerTransitionSnapshot;
      const answer = held.getMockImplementation() as (...args: unknown[]) => Promise<never>;
      held.mockClear();
      held.mockImplementationOnce(async (...args: unknown[]) => { await released.promise; return answer(...args); });
      mocks.clearHostedGame.mockClear();

      const start = expect(pressStart(adapter)).rejects.toThrow("A player left while the game was starting");
      await vi.waitFor(() => expect(held).toHaveBeenCalledOnce());
      leaver.simulateClose();
      released.resolve();
      await start;

      expect(mocks.clearHostedGame).toHaveBeenCalledOnce();
      const kinds = () => adapter.getPlayerSlots().map((slot) => slot.kind.type);
      await vi.waitFor(() => expect(kinds()).toEqual(["HostHuman", "WaitingHuman", "JoinedHuman"]));
      const typesSentTo = async (guest: FakeOpenableConnection) =>
        (await guest.getSentMessages()).map((message) => (message as P2PMessage).type);
      expect(await typesSentTo(stayer)).not.toContain("game_setup");

      const replacement = await joinGuest(emitConnection, EMPTY_DECK);
      await vi.waitFor(() => expect(kinds()).toEqual(["HostHuman", "JoinedHuman", "JoinedHuman"]));
      await pressStart(adapter);
      for (const guest of [replacement, stayer]) {
        const types = await typesSentTo(guest);
        expect(types.filter((type) => type === "game_setup")).toHaveLength(1);
        expect(types).not.toContain("game_paused");
      }
      expect(events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "opponentDisconnectedWithChoice" }));
      adapter.dispose();
    });

    it("hands the engine back once when the host leaves while the first views are read", async () => {
      const { adapter, emitConnection } = makeHost(2);
      await adapter.initialize();
      await joinGuest(emitConnection, EMPTY_DECK);
      const view = deferred<void>();
      const answer = mocks.getViewerTransitionSnapshot.getMockImplementation()!;
      mocks.getViewerTransitionSnapshot.mockClear();
      mocks.getViewerTransitionSnapshot.mockImplementationOnce(async (...args) => { await view.promise; return answer(...args); });
      for (const release of [mocks.releaseHostSession, mocks.clearHostedGame]) release.mockClear();

      const start = expect(pressStart(adapter)).rejects.toThrow("disposed during start");
      await vi.waitFor(() => expect(mocks.getViewerTransitionSnapshot).toHaveBeenCalledOnce());
      adapter.dispose();
      view.resolve();
      await start;

      expect(mocks.releaseHostSession.mock.calls).toEqual([[true, expect.any(Symbol)]]);
      expect(mocks.clearHostedGame).not.toHaveBeenCalled();
    });

    it("admits no play until Start is final, then the same guest can play", async () => {
      const { adapter, emitConnection } = makeHost(3, undefined, undefined, { gameId: "provisional-start", roomCode: "ABCDE" });
      const events = vi.fn();
      adapter.onEvent(events);
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, EMPTY_DECK);
      const other = await joinGuest(emitConnection, EMPTY_DECK);
      const view = deferred<void>();
      const answer = mocks.getViewerTransitionSnapshot.getMockImplementation()!;
      mocks.getViewerTransitionSnapshot.mockClear();
      mocks.getViewerTransitionSnapshot.mockImplementationOnce(async (...args) => { await view.promise; return answer(...args); });

      const start = pressStart(adapter);
      await vi.waitFor(() => expect(mocks.getViewerTransitionSnapshot).toHaveBeenCalledOnce());
      const previewManaPayment = vi.fn(async () => []);
      Object.assign((adapter as unknown as { wasm: object }).wasm, { previewManaPayment });
      const engine = [
        mockSubmitAction, mocks.submitInteraction, previewManaPayment, mocks.previewInteraction,
        mocks.requestTakeback, mocks.respondTakeback, mocks.cancelTakeback, mocks.exportPersistenceState,
      ];
      const saves = [persistenceMocks.saveGame, persistenceMocks.saveP2PHostSession];
      for (const call of [...engine, ...saves, events]) call.mockClear();
      const sentTypes = async (to: FakeOpenableConnection) =>
        (await to.getSentMessages()).map((message) => (message as P2PMessage).type);
      const sentToGuest = (await sentTypes(guest)).length;
      const sentToOther = (await sentTypes(other)).length;

      const pass = { type: "action", senderPlayerId: 1, action: { type: "PassPriority" } } as const;
      const loopKey = { type: "SetLoopRecordingKey", data: { key: "Released" } } as const;
      const interaction = { interactionId: "i", response: { type: "choose", data: { choiceId: "a" } } } as never;
      for (const message of [
        pass,
        { ...pass, action: loopKey },
        { type: "interaction", senderPlayerId: 1, submission: interaction },
        { type: "preview_mana_payment", requestId: 1, action: pass.action },
        { type: "preview_interaction", request: { requestId: 2, submission: interaction } },
        { type: "concede" },
        { type: "request_takeback" },
        { type: "respond_takeback", approve: true },
        { type: "cancel_takeback" },
      ]) await guest.simulateData(message as never);
      await expect(adapter.submitAction(pass.action, 0)).rejects.toThrow("not-started");
      await adapter.sendConcede();
      await adapter.kickPlayer(1);
      adapter.holdForReconnect(1);
      adapter.requestResume();
      await flushPromises(20);

      for (const call of [...engine, ...saves, events]) expect(call).not.toHaveBeenCalled();
      expect((await sentTypes(guest)).slice(sentToGuest)).toEqual([
        "action_failed", "action_failed", "action_failed", "mana_payment_preview_failed", "interaction_preview",
      ]);
      expect((await sentTypes(other)).slice(sentToOther)).toEqual([]);

      view.resolve();
      await start;
      await guest.simulateData(pass);
      await vi.waitFor(() => expect(mockSubmitAction.mock.calls).toEqual([[pass.action, 1]]));
      await vi.waitFor(async () => expect(await sentTypes(other)).toContain("state_update"));
      await vi.waitFor(() => expect(persistenceMocks.saveGame).toHaveBeenCalled());
      adapter.dispose();
    });

    it("sends a later guest's setup while the first guest's is still being sent", async () => {
      const { adapter, emitConnection } = makeHost(3);
      await adapter.initialize();
      await joinGuest(emitConnection, EMPTY_DECK);
      const second = await joinGuest(emitConnection, EMPTY_DECK);
      const sending = deferred<void>();
      const sessions = (adapter as unknown as {
        guestSessions: Map<number, { send: (message: P2PMessage) => Promise<boolean> }>;
      }).guestSessions;
      const first = sessions.get(1)!;
      const send = first.send.bind(first);
      const held = vi.fn();
      first.send = async (message) => {
        if (message.type === "game_setup") { held(); await sending.promise; }
        return send(message);
      };

      let started = false;
      const start = pressStart(adapter).then(() => { started = true; });
      await vi.waitFor(async () => expect(await second.getSentMessages()).toContainEqual(
        expect.objectContaining({ type: "game_setup", assignedPlayerId: 2 }),
      ));
      expect(held).toHaveBeenCalledOnce();
      expect(started).toBe(false);
      sending.resolve();
      await start;
      adapter.dispose();
    });

    it("gives a returning guest no view of a resumed lobby's start before it is final", async () => {
      const { adapter, emitConnection } = makeResumedHost({ gameStarted: false });
      await adapter.initialize();
      const host = adapter as unknown as { gameRunState: string };
      expect(host.gameRunState).toBe("not-started");
      mocks.getViewerSnapshot.mockClear();
      const guest = await joinGuest(emitConnection, { type: "reconnect", playerToken: "guest-token" });
      await vi.waitFor(async () => expect(await guest.getSentMessages()).toContainEqual(
        expect.objectContaining({ type: "reconnect_rejected" }),
      ));
      expect(mocks.getViewerSnapshot).not.toHaveBeenCalled();
      adapter.dispose();
    });

    it("can start again after the seat view of a start fails", async () => {
      const { adapter, emitConnection } = makeHost(2);
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, EMPTY_DECK);
      await vi.waitFor(() => expect(adapter.getPlayerSlots()[1].kind.type).toBe("JoinedHuman"));
      mocks.clearHostedGame.mockClear();
      mockProjectSeatView.mockRejectedValueOnce(new Error("seat view failed"));

      await expect(pressStart(adapter)).rejects.toThrow("seat view failed");
      expect(mocks.clearHostedGame).toHaveBeenCalledOnce();

      await pressStart(adapter);
      expect(await guest.getSentMessages()).toContainEqual(expect.objectContaining({ type: "game_setup" }));
      adapter.dispose();
    });

    it("rejects a guest's illegal deck at the seat it moved to before the check ran", async () => {
      const { adapter, joinSecond, openSeatOne, removeSeatOne } = await archenemyLobby();
      // The host opens and removes seat 1 while the second guest is still joining, so both
      // changes run ahead of that guest's deck check.
      let admit!: () => void;
      const held = new Promise<void>((resolve) => { admit = resolve; });
      mocks.admitDeckPrintings.mockImplementationOnce(async (printings) => { await held; return printings ?? []; });
      mocks.evaluateDeckFormatGate.mockResolvedValueOnce({ compatible: false, reasons: ["Banned card"] });
      const second = await joinSecond();
      const changes = [openSeatOne(), removeSeatOne()];
      admit();
      await Promise.all(changes);

      await vi.waitFor(async () => expect(await second.getSentMessages()).toContainEqual(
        expect.objectContaining({ type: "kick", reason: "Deck rejected: Banned card" }),
      ));
      await vi.waitFor(() => expect(lastSave().guestDecks).toEqual({
        1: expect.objectContaining({ main_deck: ["deck-2"] }),
      }));
      expect(adapter.getPlayerSlots().map((slot) => slot.kind.type)).toEqual(["HostHuman", "JoinedHuman", "WaitingHuman"]);
      adapter.dispose();
    });

    it("asks for the AI's key by its engine seat after a deliberate partial start", async () => {
      const { adapter, emitConnection } = makeHost(4);
      await adapter.initialize();
      const guestA = await joinGuest(emitConnection, EMPTY_DECK);
      await seatAi(adapter, 2);
      await joinGuest(emitConnection, EMPTY_DECK);
      guestA.simulateClose();
      await vi.waitFor(() => expect(adapter.getPlayerSlots().map((slot) => slot.kind.type))
        .toEqual(["HostHuman", "WaitingHuman", "Ai", "JoinedHuman"]));
      await pressStart(adapter);
      // Engine seats are Host 0, AI 1, guest 2.
      const [, , playerCount] = mockInitializeHostGame.mock.calls[0] as unknown as [unknown, unknown, number];
      expect(playerCount).toBe(3);

      mockGetState.mockResolvedValue({
        ...gameStateFactory.withPlayers(0, 1, 2).onTurn(3).build(),
        waiting_for: { type: "Priority", data: { player: 0 } },
        priority_player: 0,
        loop_detection: { type: "Tournament" },
      });
      (mocks.getAiLoopKeyProposal as ReturnType<typeof vi.fn>).mockReset().mockResolvedValue(null);
      await adapter.submitAction({ type: "PassPriority" } as never, 0);

      expect(mocks.getAiLoopKeyProposal).toHaveBeenCalledWith([1]);
      adapter.dispose();
    });

    it.each([
      ["Tournament", 1],
      ["Interactive", 0],
      ["Off", 0],
    ] as const)("releases a disconnected guest's key in the engine while play is paused (%s)", async (mode, releases) => {
      const { adapter, emitConnection } = makeHost(3, 5_000, undefined, undefined, {
        match_type: "Bo1",
        loop_detection: { type: "Off" },
      });
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, EMPTY_DECK);
      await joinGuest(emitConnection, EMPTY_DECK);
      await adapter.initializeGame();
      mockGetState.mockResolvedValue({ ...remoteState("live"), loop_detection: { type: mode } });
      mockSubmitAction.mockClear();

      guest.simulateClose();
      await flushPromises();

      expect((adapter as unknown as { gameRunState: string }).gameRunState).toBe("paused-disconnect");
      const keySends = mockSubmitAction.mock.calls.filter(([action]) =>
        (action as GameAction).type === "SetLoopRecordingKey");
      expect(keySends).toEqual(
        Array.from({ length: releases }, () => [{ type: "SetLoopRecordingKey", data: { key: "Released" } }, 1]),
      );
      adapter.dispose();
    });

    it.each([
      ["Tournament", {}, 1],
      ["Interactive", { 1: "AllTurns" }, 0],
      ["Off", { 1: "AllTurns" }, 0],
    ] as const)("acknowledges a guest that reconnects before the mode read answers with its key released (%s)", async (mode, ackKeys, releases) => {
      const { adapter, emitConnection } = makeHost(3, 5_000, undefined, undefined, {
        match_type: "Bo1",
        loop_detection: { type: "Off" },
      });
      const resumed: string[] = [];
      adapter.onEvent((e) => { if (e.type === "gameResumed") resumed.push("RESUMED"); });
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, EMPTY_DECK);
      await joinGuest(emitConnection, EMPTY_DECK);
      await adapter.initializeGame();
      await flushPromises(20);
      const setup = (await guest.getSentMessages()).find((m) => (m as P2PMessage).type === "game_setup") as Extract<P2PMessage, { type: "game_setup" }>;

      // The engine worker runs posted calls in post order, each answering on a later macrotask.
      let keyHeld = true;
      let worker: Promise<unknown> = Promise.resolve();
      const fifo = <T,>(run: () => T): Promise<T> => {
        const answer = worker.then(() => new Promise<T>((resolve) => setTimeout(() => resolve(run()), 0)));
        worker = answer.then(() => undefined, () => undefined);
        return answer;
      };
      const held = () => (keyHeld ? { 1: "AllTurns" } : {});
      const submitImpl = mockSubmitAction.getMockImplementation();
      mocks.getState.mockImplementation(() => fifo(() => ({ ...remoteState("live"), loop_detection: { type: mode }, loop_keys_held: held() })) as never);
      mockGetViewerSnapshot.mockImplementation((pid: number) => fifo(() => ({ state: { filteredFor: pid, players: [], loop_keys_held: held() }, actions: [], autoPassRecommended: false })) as never);
      mockSubmitAction.mockClear();
      mockSubmitAction.mockImplementation(((action: GameAction) => fifo(() => {
        if (action.type === "SetLoopRecordingKey") keyHeld = false;
        return { events: [], log_entries: [] };
      })) as never);
      mocks.pendingTakeback.mockImplementation(() => fifo(() => null));
      try {
        guest.simulateClose();
        const returning = await joinGuest(emitConnection, { type: "reconnect", playerToken: setup.playerToken! });
        await vi.waitFor(() => expect(resumed).toContain("RESUMED"), { timeout: 3000 });

        const ack = (await returning.getSentMessages()).find((m) => (m as P2PMessage).type === "reconnect_ack") as { state: { loop_keys_held?: unknown } };
        expect(ack.state.loop_keys_held).toEqual(ackKeys);
        expect(mockSubmitAction.mock.calls.filter(([action]) => (action as GameAction).type === "SetLoopRecordingKey")).toHaveLength(releases);
      } finally {
        mockSubmitAction.mockImplementation(submitImpl!);
        adapter.dispose();
      }
    });

    const RELEASED: GameAction = { type: "SetLoopRecordingKey", data: { key: "Released" } };
    const HELD: GameAction = { type: "SetLoopRecordingKey", data: { key: { Held: { scope: "AllTurns" } } } };
    const keySends = () => mockSubmitAction.mock.calls
      .filter(([action]) => (action as GameAction).type === "SetLoopRecordingKey");

    /** A started 3p Tournament host whose guest 1 has just disconnected (`paused-disconnect`). */
    async function hostPausedByGuestOne() {
      const { adapter, emitConnection } = makeHost(3, 5_000, undefined, undefined, {
        match_type: "Bo1",
        loop_detection: { type: "Off" },
      });
      await adapter.initialize();
      const guestA = await joinGuest(emitConnection, EMPTY_DECK);
      const guestB = await joinGuest(emitConnection, EMPTY_DECK);
      await adapter.initializeGame();
      mockGetState.mockResolvedValue({ ...remoteState("live"), loop_detection: { type: "Tournament" } });
      guestA.simulateClose();
      await flushPromises();
      expect((adapter as unknown as { gameRunState: string }).gameRunState).toBe("paused-disconnect");
      mockSubmitAction.mockClear();
      return { adapter, guestB };
    }

    it("sends no late release into a newer game after this host is disposed", async () => {
      const { adapter, emitConnection } = makeHost(3, 5_000, undefined, undefined, {
        match_type: "Bo1",
        loop_detection: { type: "Off" },
      });
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, EMPTY_DECK);
      await joinGuest(emitConnection, EMPTY_DECK);
      await adapter.initializeGame();
      await flushPromises(20);
      const live = { ...remoteState("live"), loop_detection: { type: "Tournament" } };
      const heldReads: Array<() => void> = [];
      let holding = true;
      mocks.getState.mockImplementation((() => holding
        ? new Promise((resolve) => heldReads.push(() => resolve(live)))
        : Promise.resolve(live)) as never);
      mockSubmitAction.mockClear();

      guest.simulateClose();
      await flushPromises();
      expect(heldReads).toHaveLength(1);
      expect(keySends()).toEqual([]);
      adapter.dispose();

      holding = false;
      const second = makeHost(2, 5_000, undefined, undefined, { match_type: "Bo1", loop_detection: { type: "Tournament" } });
      await second.adapter.initialize();
      await joinGuest(second.emitConnection, EMPTY_DECK);
      await second.adapter.initializeGame();
      await flushPromises(20);
      for (const settle of heldReads.splice(0)) settle();
      await flushPromises(30);

      expect(keySends()).toEqual([]);
      second.adapter.dispose();
    });

    it("applies the host seat's release then press during a disconnect pause, and still refuses its pass", async () => {
      const { adapter } = await hostPausedByGuestOne();

      await expect(adapter.submitAction(RELEASED, 0)).resolves.toBeDefined();
      await expect(adapter.submitAction(HELD, 0)).resolves.toBeDefined();
      await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0))
        .rejects.toMatchObject({ code: "P2P_PAUSED" });

      expect(mockSubmitAction.mock.calls).toEqual([[RELEASED, 0], [HELD, 0]]);
      adapter.dispose();
    });

    it("applies a guest seat's release then press during another guest's disconnect pause, and still refuses its pass", async () => {
      const { adapter, guestB } = await hostPausedByGuestOne();
      const sentBefore = (await guestB.getSentMessages()).length;

      for (const action of [RELEASED, HELD, { type: "PassPriority" } as GameAction]) {
        await guestB.simulateData({ type: "action", senderPlayerId: 2, action });
        await flushPromises(10);
      }

      expect(mockSubmitAction.mock.calls).toEqual([[RELEASED, 2], [HELD, 2]]);
      const failures = (await guestB.getSentMessages()).slice(sentBefore)
        .filter((m) => (m as P2PMessage).type === "action_failed");
      expect(failures).toEqual([expect.objectContaining({ message: "Game paused-disconnect" })]);
      adapter.dispose();
    });

    it.each(["paused-disconnect", "paused-manual"])("reports the host's Stop in %s as not sent", async (pause) => {
      const { adapter } = await hostPausedByGuestOne();
      try {
        if (pause === "paused-manual") adapter.holdForReconnect(1);
        await expect(adapter.submitAction({ type: "CancelAutoPass" }, 0))
          .rejects.toMatchObject({ code: AdapterErrorCode.ACTION_NOT_SENT });
        expect(mockSubmitAction).not.toHaveBeenCalledWith({ type: "CancelAutoPass" }, 0);
      } finally {
        adapter.dispose();
      }
    });

    it.each(["paused-disconnect", "paused-manual"])("reports a guest's Stop in %s as not sent", async (pause) => {
      const { adapter, guestB } = await hostPausedByGuestOne();
      try {
        if (pause === "paused-manual") adapter.holdForReconnect(1);
        await guestB.simulateData({ type: "action", senderPlayerId: 2, action: { type: "CancelAutoPass" }, requestId: 71 });
        await vi.waitFor(async () => expect(await guestB.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "action_failed", message: `Game ${pause}`, requestId: 71, delivery: "not-sent",
        })));
        expect(mockSubmitAction).not.toHaveBeenCalledWith({ type: "CancelAutoPass" }, 2);
      } finally {
        adapter.dispose();
      }
    });
  });
});

describe("P2PHostAdapter — bound draft match concession", () => {
  it("installs the capability only when a pod binding supplies its forwarder", async () => {
    const { peer, onGuestConnected } = createFakePeer();
    const onConcede = vi.fn();
    const adapter = new P2PHostAdapter(
      { player: { main_deck: [], sideboard: [] }, opponent: { main_deck: [], sideboard: [] }, ai_decks: [] },
      peer as unknown as Peer,
      onGuestConnected,
      2,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { onConcede },
    );

    expect(supportsMatchConcede(adapter)).toBe(true);
    await adapter.initialize();
    markStarted(adapter);
    adapter.sendMatchConcede();
    adapter.sendMatchConcede();
    expect(onConcede).toHaveBeenCalledTimes(1);
    expect(onConcede).toHaveBeenCalledWith(0);
    adapter.dispose();
  });

  it("routes a bound guest request to match settlement without conceding the engine game", async () => {
    const { peer, onGuestConnected, emitConnection } = createFakePeer();
    const onConcede = vi.fn();
    const adapter = new P2PHostAdapter(
      { player: { main_deck: [], sideboard: [] }, opponent: { main_deck: [], sideboard: [] }, ai_decks: [] },
      peer as unknown as Peer,
      onGuestConnected,
      2,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { onConcede },
    );
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    mockSubmitAction.mockClear();

    await guest.simulateData({ type: "match_concede" });

    expect(onConcede).toHaveBeenCalledTimes(1);
    expect(onConcede).toHaveBeenCalledWith(1);
    expect(mockSubmitAction).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "Concede" }),
      expect.anything(),
    );
    adapter.dispose();
  });

  it("rejects a protected match request when no draft binding was installed", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    guest.sent.length = 0;

    await guest.simulateData({ type: "match_concede" });

    expect(await guest.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "action_failed",
      message: "Whole-match concession is unavailable for this game",
    }));
    adapter.dispose();
  });
});

/**
 * On a memory-constrained device the host's engine is the same worker local
 * play uses, so teardown must clear engine state for the claimant and only the
 * claimant, and a start must never overwrite a game that is already live.
 */
describe("P2PHostAdapter — shared-engine ownership", () => {
  beforeEach(() => {
    // Earlier suites leave persistent `mockResolvedValue` overrides on the AI
    // mocks (`mockClear` does not undo those). Restore a board where the host
    // holds priority and no AI proposal is pending, so `runAiLoop` returns
    // immediately and these tests observe only the ownership bookkeeping.
    mockGetState.mockResolvedValue({
      players: [],
      objects: {},
      priority_player: 0,
      waiting_for: { type: "Priority", data: { player: 0 } },
    });
    mockGetAiActionProposal.mockResolvedValue(null);
  });

  async function seatAi(adapter: P2PHostAdapter): Promise<void> {
    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } },
      },
    });
  }

  async function startedHost(): Promise<P2PHostAdapter> {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await seatAi(adapter);
    await adapter.initializeGame();
    return adapter;
  }

  it("clears the engine state it installed when the host tears down", async () => {
    const adapter = await startedHost();
    mocks.releaseHostSession.mockClear();

    adapter.dispose();

    expect(mocks.releaseHostSession).toHaveBeenCalledWith(true, expect.any(Symbol));
  });

  it("leaves the engine untouched when a host that never started tears down", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    mocks.releaseHostSession.mockClear();

    adapter.dispose();

    expect(mocks.releaseHostSession).toHaveBeenCalledWith(false);
  });

  it("does not let another host's teardown clear the claimant's game", async () => {
    const claimant = await startedHost();
    const { adapter: other } = makeHost(2);
    await other.initialize();

    mocks.releaseHostSession.mockClear();
    other.dispose();
    expect(mocks.releaseHostSession).toHaveBeenCalledWith(false);

    mocks.releaseHostSession.mockClear();
    claimant.dispose();
    expect(mocks.releaseHostSession).toHaveBeenCalledWith(true, expect.any(Symbol));
  });

  function occupiedRefusal(): AdapterError {
    return new AdapterError(
      AdapterErrorCode.ENGINE_OCCUPIED,
      "Finish or leave your current game before starting a new one.",
      false,
    );
  }

  it("surfaces the engine's refusal when it already holds a game", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await seatAi(adapter);
    // The engine is the authority, not a client-side probe: it tests occupancy
    // and installs inside one synchronous worker task, so a local
    // `initializeGame` on the same shared worker cannot land in between.
    mockInitializeHostGame.mockRejectedValueOnce(occupiedRefusal());

    await expect(adapter.initializeGame()).rejects.toThrow(
      /Finish or leave your current game/,
    );
    // A refused claim installed nothing, so there is nothing to compensate.
    // `releaseHostSession(true)` here would run `resetGameState()` on the
    // shared engine and destroy the live local game the refusal just protected.
    expect(mocks.releaseHostSession).toHaveBeenCalledWith(false, expect.any(Symbol));
    expect(mocks.releaseHostSession).not.toHaveBeenCalledWith(true);
    expect(mockSetMultiplayerMode).not.toHaveBeenCalled();
    adapter.dispose();
  });

  it("leaves the engine untouched when a refused claim is disposed concurrently", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await seatAi(adapter);
    // "Cancel hosting" clicked while a refused start is still in flight:
    // `dispose()` sets `disposed` synchronously, so the catch takes its
    // *disposed* branch — which routes to `releaseHostSession` as well. With
    // `true` that branch would reset the very game the refusal protected. The
    // test above never disposes, so only this one covers that exit.
    const gate = deferred<undefined>();
    mockInitializeHostGame.mockImplementationOnce(async () => {
      await gate.promise;
      throw occupiedRefusal();
    });
    const start = adapter.initializeGame();
    await vi.waitFor(() => {
      expect(mockInitializeHostGame).toHaveBeenCalled();
    });

    adapter.dispose();
    mocks.releaseHostSession.mockClear();
    gate.resolve(undefined);

    await expect(start).rejects.toThrow(/disposed during start/);
    expect(mocks.releaseHostSession).toHaveBeenCalledWith(false);
    expect(mocks.releaseHostSession).not.toHaveBeenCalledWith(true);
  });

  it("hands the engine back when teardown lands while the start call is in flight", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await seatAi(adapter);
    // Park inside the host-start call — the real window is the card-DB load it
    // awaits, seconds wide with "Cancel hosting" one click away. Here the
    // engine *accepted*, so this bail owns the state it installed and has to
    // hand it back, flag included; nothing else ever clears it.
    const install = deferred<{ events: [] }>();
    mockInitializeHostGame.mockReturnValueOnce(install.promise);
    const start = adapter.initializeGame();
    await vi.waitFor(() => {
      expect(mockInitializeHostGame).toHaveBeenCalled();
    });

    adapter.dispose();
    mocks.releaseHostSession.mockClear();
    install.resolve({ events: [] });

    await expect(start).rejects.toThrow(/disposed during start/);
    expect(mocks.releaseHostSession).toHaveBeenCalledWith(true, expect.any(Symbol));
  });

  it("leaves the engine untouched when the start call rejects for any other reason", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();
    await seatAi(adapter);
    // The engine also rejects on deck validation, and on "Card database not
    // loaded" whenever `ensureCardDb` swallowed a fetch failure — routine on
    // the flaky-network devices that share this worker. No engine state is
    // installed on any of those paths either.
    const refusal = new Error("Card database not loaded");
    mockInitializeHostGame.mockRejectedValueOnce(refusal);

    await expect(adapter.initializeGame()).rejects.toThrow(refusal);

    expect(mockSetMultiplayerMode).not.toHaveBeenCalled();
    expect(mocks.releaseHostSession).toHaveBeenCalledWith(false, expect.any(Symbol));
    expect(mocks.releaseHostSession).not.toHaveBeenCalledWith(true);
    adapter.dispose();
  });

  it("fails loud on engine calls after teardown", async () => {
    const { adapter } = makeHost(2);
    await adapter.initialize();

    adapter.dispose();

    await expect(adapter.getState()).rejects.toThrow("P2P host adapter has been disposed");
    await expect(adapter.submitAction({ type: "PassPriority" }, 0)).rejects.toThrow(
      "P2P host adapter has been disposed",
    );
  });
});

describe("P2P wire-protocol version gate", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  const bestowState = (): GameState => ({
    ...remoteState("bestowed setup"),
    objects: {
      "42": {
        id: 42, name: "Springheart Nantuko", owner: 0, controller: 0,
        zone: "Battlefield", attached_to: { type: "Object", data: 43 },
        bestow_form: { removed_creature_subtypes: ["Insect", "Monk"] },
      },
    },
  } as unknown as GameState);

  const setupFrameAt = (wireProtocolVersion: number | undefined) => ({
    type: "game_setup" as const,
    wireProtocolVersion,
    assignedPlayerId: 1,
    playerToken: "seat-token",
    state: bestowState(),
    events: [],
    legalActions: [],
    autoPassRecommended: false,
    manaPaymentShortcutActions: [],
  });

  function makeGuest(
    conn: FakeDataConnection = new FakeDataConnection(),
    peer?: unknown,
    existingPlayerToken?: string,
  ) {
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      (peer ?? createFakePeer().peer) as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
      existingPlayerToken,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    return { conn, adapter, emitted };
  }

  const sentOfType = async (conn: FakeDataConnection, type: string) =>
    (await conn.getSentMessages()).find(
      (m) => typeof m === "object" && m !== null && (m as { type: string }).type === type,
    ) as { type: string; reason?: string; wireProtocolVersion?: number } | undefined;

  const guestPayments = resolutionCases.filter(([name]) => name === "Guest" || name === "Tithe");
  it.each(guestPayments)("delivers and clears a guest payment through the subscribed adapter %s %j", async (name, action) => {
    const { wait, viewers, chooser, view } = paymentFrame(name);
    const { adapter, conn, emitted } = makeGuest();
    try {
      await adapter.initialize();
      await conn.simulateData({ ...setupFrameAt(WIRE_PROTOCOL_VERSION), revision: 1 });
      await adapter.initializeGame();
      emitted.mockClear();
      await conn.simulateData({ type: "state_update", revision: 2,
        state: { ...bestowState(), waiting_for: wait, derived: viewers[1] },
        events: [], logEntries: [], legalActions: [], autoPassRecommended: false, manaPaymentShortcutActions: [] });
      const snapshot = await adapter.getSnapshot();
      expect(emitted).toHaveBeenCalledWith(expect.objectContaining({
        type: "stateChanged", snapshot: expect.objectContaining({ state: snapshot.state }),
      }));
      expect(chooser).toBe(1);
      expect(snapshot.state.waiting_for).toEqual(wait);
      expect(snapshot.state.derived?.choice_presentation).toEqual(view);
      const pending = adapter.submitAction(action, 1);
      const commands = (await conn.getSentMessages()).filter(m => (m as { type?: string }).type === "action");
      expect(commands).toEqual([expect.objectContaining({ senderPlayerId: 1, action })]);
      emitted.mockClear();
      await conn.simulateData({ type: "state_update", revision: 3, state: bestowState(),
        requestId: (commands[0] as { requestId?: string }).requestId,
        events: [], logEntries: [], legalActions: [], autoPassRecommended: false, manaPaymentShortcutActions: [] });
      await pending;
      // A correlated reply settles the pending command exactly once.
      expect(emitted).not.toHaveBeenCalledWith(expect.objectContaining({ type: "stateChanged" }));
      expect((await adapter.getState()).derived?.choice_presentation).toBeUndefined();
    } finally { adapter.dispose(); }
  });

  it("delivers activation preview text from the host projection to the guest on setup and update", async () => {
    const setup = { 73: { 0: "{T}, Sacrifice ~: Add one mana of any color" } };
    const update = {
      ...setup,
      42: { 1: "Equip {2}: Attach ~ to target creature you control. Activate only as a sorcery." },
    };
    let text = setup;
    mockGetViewerSnapshot.mockImplementation(async (pid: number) => ({
      state: {
        ...remoteState("preview"), filteredFor: pid, players: [],
        derived: { activation_preview_text: structuredClone(text) },
      },
      actions: [], autoPassRecommended: false,
    }));
    const host = makeHost(2);
    const guest = makeGuest();
    try {
      await host.adapter.initialize();
      await guest.adapter.initialize();
      const connection = await joinGuest(host.emitConnection, {
        type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } },
      });
      await host.adapter.initializeGame();
      const first = await sentOfType(connection, "game_setup");
      expect(first).toBeDefined();
      await guest.conn.simulateData(first);
      await guest.adapter.initializeGame();
      expect((await guest.adapter.getState()).derived?.activation_preview_text).toEqual(setup);

      text = update;
      await host.adapter.submitAction({ type: "PassPriority" }, 0);
      const next = await sentOfType(connection, "state_update");
      expect(next).toBeDefined();
      await guest.conn.simulateData(next);
      expect((await guest.adapter.getSnapshot()).state.derived?.activation_preview_text).toEqual(update);
    } finally {
      guest.adapter.dispose();
      host.adapter.dispose();
    }
  });

  // Relocated here from `protocol.test.ts`, where this pair guarded
  // `validateMessage`. The version rule now lives solely in
  // `P2PGuestAdapter.handleHostMessage`, so an instrument pointed at the
  // validator would guard nothing; this one points at the adapter's DECISION.
  // The frame also traverses the real validator on the way in — this file's
  // decode stub ends in `real.validateMessage` — so a regression that put the
  // check back into the transport would surface here as the refusing half
  // never emitting.
  //
  it.each([115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138])("refuses independent earlier wire history v%s", async (version) => {
    const refusing = makeGuest();
    await refusing.adapter.initialize();
    await refusing.conn.simulateData(setupFrameAt(version));

    await expect(refusing.adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
      message: expect.stringContaining("Wire protocol mismatch"),
    });
    expect(refusing.emitted).toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );
  });

  // Admission stays exact-current as registry records advance the wire version.
  // Every refusal has a populated current-frame positive reach guard.
  it.each([WIRE_PROTOCOL_VERSION - 1, WIRE_PROTOCOL_VERSION + 1, undefined])("refuses skewed wire protocol %s and admits its own", async (version) => {
    const refusing = makeGuest();
    await refusing.adapter.initialize();
    await refusing.conn.simulateData(setupFrameAt(version));

    await expect(refusing.adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
      message: expect.stringContaining("Wire protocol mismatch"),
    });
    expect(refusing.emitted).toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );

    const admitting = makeGuest();
    await admitting.adapter.initialize();
    await admitting.conn.simulateData(setupFrameAt(WIRE_PROTOCOL_VERSION));

    await expect(admitting.adapter.initializeGame()).resolves.toBeDefined();
    expect((await admitting.adapter.getState()).objects["42"]).toMatchObject({
      id: 42, bestow_form: { removed_creature_subtypes: ["Insect", "Monk"] },
    });
    expect(refusing.emitted).not.toHaveBeenCalledWith(expect.objectContaining({ type: "stateChanged" }));
    expect(refusing.emitted).not.toHaveBeenCalledWith(expect.objectContaining({ type: "playerIdentity" }));
    await expect(refusing.adapter.getState()).rejects.toThrow("No game state available");
    expect(admitting.emitted).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );
  });

  it.each((["Teamwork", "Conspire"] as const).flatMap(current =>
    (["game_setup", "reconnect_ack"] as const).map(type => [type, current] as const)))("repeatable_version %s %s", async (type, current) => {
    for (const version of [WIRE_PROTOCOL_VERSION - 1, WIRE_PROTOCOL_VERSION + 1, undefined, WIRE_PROTOCOL_VERSION]) {
      const guest = makeGuest(new FakeDataConnection(), undefined, type === "reconnect_ack" ? "prior-token" : undefined);
      const prior = version === WIRE_PROTOCOL_VERSION - 1;
      const { wait, view } = protocolDeclaration(prior, current);
      const state = { ...bestowState(), waiting_for: wait, derived: { choice_presentation: view } };
      try {
        await guest.adapter.initialize();
        await guest.conn.simulateData({ ...setupFrameAt(version), type, state });
        if (version === WIRE_PROTOCOL_VERSION) {
          await guest.adapter.initializeGame();
          expect((await guest.adapter.getState()).derived?.choice_presentation).toEqual(view);
        } else {
          await expect(guest.adapter.initializeGame()).rejects.toMatchObject({ code: "P2P_REJECTED" });
          await expect(guest.adapter.getState()).rejects.toThrow("No game state available");
          for (const event of ["playerIdentity", "stateChanged"]) {
            expect(guest.emitted).not.toHaveBeenCalledWith(expect.objectContaining({ type: event }));
          }
        }
      } finally {
        guest.adapter.dispose();
      }
    }
  });

  it("requires the current wire version before adopting a Ward Blight prompt", async () => {
    const state: GameState = {
      ...bestowState(),
      waiting_for: {
        type: "UnlessBlightChoice",
        data: {
          player: 1,
          counters: 2,
          creatures: [42],
          cost: { type: "Blight", count: 2 },
          pending_effect: {},
          remaining: [],
        },
      },
    };
    const earlier = makeGuest();
    await earlier.adapter.initialize();
    await earlier.conn.simulateData({ ...setupFrameAt(WIRE_PROTOCOL_VERSION - 1), state });
    await expect(earlier.adapter.initializeGame()).rejects.toMatchObject({ code: "P2P_REJECTED" });
    await expect(earlier.adapter.getState()).rejects.toThrow("No game state available");

    const current = makeGuest();
    await current.adapter.initialize();
    await current.conn.simulateData({ ...setupFrameAt(WIRE_PROTOCOL_VERSION), state });
    await current.adapter.initializeGame();
    expect((await current.adapter.getState()).waiting_for).toEqual(state.waiting_for);
    earlier.adapter.dispose();
    current.adapter.dispose();
  });

  it.each([132, 133, 134, 135, 136, 137, 138, 139, 140, WIRE_PROTOCOL_VERSION - 1, WIRE_PROTOCOL_VERSION + 1, undefined])("refuses incompatible reconnect acknowledgement %s before adopting populated Bestow state", async (version) => {
    const refusing = makeGuest(new FakeDataConnection(), undefined, "prior-token");
    await refusing.adapter.initialize();
    await refusing.conn.simulateData({ ...setupFrameAt(version), type: "reconnect_ack" });
    await expect(refusing.adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED", message: expect.stringContaining("Wire protocol mismatch"),
    });
    expect(refusing.emitted).not.toHaveBeenCalledWith(expect.objectContaining({ type: "stateChanged" }));
    expect(refusing.emitted).not.toHaveBeenCalledWith(expect.objectContaining({ type: "playerIdentity" }));
    await expect(refusing.adapter.getState()).rejects.toThrow("No game state available");

    const admitting = makeGuest(new FakeDataConnection(), undefined, "prior-token");
    await admitting.adapter.initialize();
    await admitting.conn.simulateData({ ...setupFrameAt(WIRE_PROTOCOL_VERSION), type: "reconnect_ack" });
    await expect(admitting.adapter.initializeGame()).resolves.toBeDefined();
    expect((await admitting.adapter.getState()).objects["42"]).toMatchObject({
      id: 42, bestow_form: { removed_creature_subtypes: ["Insect", "Monk"] },
    });
    expect(admitting.emitted).toHaveBeenCalledWith(expect.objectContaining({ type: "stateChanged" }));
    refusing.adapter.dispose();
    admitting.adapter.dispose();
  });

  it.each([132, 133, 134, 135, 136, 137, 138, 139, 140, WIRE_PROTOCOL_VERSION - 1, WIRE_PROTOCOL_VERSION + 1, undefined])("host rejects incompatible peers %s before seat or reconnect adoption", async (version) => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const oldJoin = await joinGuest(emitConnection, {
      type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } },
      wireProtocolVersion: version,
    });
    expect(await sentOfType(oldJoin, "reconnect_rejected")).toBeDefined();
    expect(oldJoin.open).toBe(false);
    expect(await sentOfType(oldJoin, "game_setup")).toBeUndefined();

    const printing = { set_code: "m21", collector_number: "272", finish: { foil: "standard" as const } };
    const forest = buildGameObject({ id: 271, name: "Forest", zone: "Battlefield", printing });
    mockGetViewerSnapshot.mockImplementation(async (pid: number) => ({
      state: { ...remoteState("current setup"), filteredFor: pid, players: [], objects: { [forest.id]: forest } },
      actions: [], autoPassRecommended: false,
    }));
    const current = await joinGuest(emitConnection, {
      type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } },
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    });
    await adapter.initializeGame();
    const setup = (await current.getSentMessages()).find(
      (message): message is Extract<P2PMessage, { type: "game_setup" }> =>
        typeof message === "object" && message !== null && (message as { type?: string }).type === "game_setup",
    );
    expect(setup).toBeDefined();
    expect(setup!.assignedPlayerId).toBe(1);
    expect(setup!.state.objects[forest.id].printing).toEqual(printing);
    expect(await sentOfType(current, "reconnect_rejected")).toBeUndefined();
    current.simulateClose();
    const oldReconnect = await joinGuest(emitConnection, {
      type: "reconnect", playerToken: setup!.playerToken, wireProtocolVersion: version,
    });
    expect(await sentOfType(oldReconnect, "reconnect_rejected")).toBeDefined();
    expect(oldReconnect.open).toBe(false);
    expect(await sentOfType(oldReconnect, "reconnect_ack")).toBeUndefined();
    const currentReconnect = await joinGuest(emitConnection, {
      type: "reconnect", playerToken: setup!.playerToken, wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    });
    expect(await sentOfType(currentReconnect, "reconnect_ack")).toBeDefined();
    expect(await sentOfType(currentReconnect, "reconnect_rejected")).toBeUndefined();
    adapter.dispose();
  });

  it("rejects a malformed present authority before bootstrap adoption", async () => {
    const guest = makeGuest();
    await guest.adapter.initialize();
    await guest.conn.simulateData({
      ...setupFrameAt(WIRE_PROTOCOL_VERSION),
      authority: { sessionKey: "session", hostIncarnation: "host", extra: true },
    } as never);

    await expect(guest.adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
      message: "Host sent a malformed P2P authority",
    });
    expect(guest.emitted).toHaveBeenCalledWith(expect.objectContaining({
      type: "reconnectFailed",
      reason: "Host sent a malformed P2P authority",
    }));
  });

  // Derived, not a literal: this gate tests "unequal", not any particular
  // version, so it must not become a second bump tripwire. The literal-stamped
  // instrument is the guest-side pair above.
  const SKEWED_GUEST_VERSION = WIRE_PROTOCOL_VERSION + 1;

  it("refuses a guest whose first contact stamps a different wire version", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();

    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
      wireProtocolVersion: SKEWED_GUEST_VERSION,
    });

    const rejected = await sentOfType(guest, "reconnect_rejected");
    expect(rejected).toBeDefined();
    // Mirrors the guest-side wording so both peers read the same sentence.
    expect(rejected!.reason).toBe(
      `Wire protocol mismatch: guest sent v${SKEWED_GUEST_VERSION}, this host speaks v${WIRE_PROTOCOL_VERSION}. Refresh both windows.`,
    );
    expect(guest.open).toBe(false);
    expect(await sentOfType(guest, "game_setup")).toBeUndefined();
    adapter.dispose();
  });

  it("refuses a guest that omits the mandatory wire version", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();

    const guest = new FakeOpenableConnection();
    emitConnection(guest as unknown as DataConnection);
    guest.fireOpen();
    await guest.simulateData({
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });

    expect(await sentOfType(guest, "reconnect_rejected")).toEqual(expect.objectContaining({
      reason: expect.stringContaining("Wire protocol version required"),
    }));
    expect(guest.open).toBe(false);
    expect(await sentOfType(guest, "game_setup")).toBeUndefined();
    adapter.dispose();
  });

  // The two first-contact stamp sites, asserted on the OUTBOUND frame. Neither
  // was covered before: deleting either stamp left the whole suite green,
  // because a guest that fails to stamp is rejected before the host allocates
  // a seat. A
  // refactor dropping the `guest_deck` stamp would turn Unit 2 into a no-op
  // for every fresh join — the common path — with nothing red.
  it("stamps the wire version on both first-contact guest messages", async () => {
    const fresh = makeGuest();
    await fresh.adapter.initialize();
    // `initialize` does not await its own send: `peer.ts` queues the encode,
    // and `getSentMessages` drains decode-side work only. Flush the queue
    // before reading, or the frame has not reached `conn.send` yet.
    await vi.advanceTimersByTimeAsync(0);
    const guestDeck = await sentOfType(fresh.conn, "guest_deck");
    expect(guestDeck).toBeDefined();
    expect(guestDeck!.wireProtocolVersion).toBe(WIRE_PROTOCOL_VERSION);

    const resuming = makeGuest(new FakeDataConnection(), undefined, "prior-token");
    await resuming.adapter.initialize();
    await vi.advanceTimersByTimeAsync(0);
    const reconnect = await sentOfType(resuming.conn, "reconnect");
    expect(reconnect).toBeDefined();
    expect(reconnect!.wireProtocolVersion).toBe(WIRE_PROTOCOL_VERSION);
  });

  // The third stamp site: a guest that drops and comes back through
  // `attemptReconnect` must still carry the version, or every reconnection
  // after a transient blip would look like an old bundle to the host.
  it("stamps the wire version on a reconnect after a transient drop", async () => {
    const initialConn = new FakeDataConnection();
    const rejoinConn = new FakeOpenableConnection();
    const peer = {
      on() {},
      off() {},
      destroy() {},
      connect: () => rejoinConn,
    };
    const { adapter, conn } = makeGuest(initialConn, peer);
    await adapter.initialize();
    await conn.simulateData(setupFrameAt(WIRE_PROTOCOL_VERSION));
    await adapter.initializeGame();

    conn.simulateClose();
    // Drain the first backoff step, then complete the WebRTC open handshake
    // the reconnect path awaits.
    await vi.advanceTimersByTimeAsync(1_000);
    rejoinConn.fireOpen();
    await vi.advanceTimersByTimeAsync(0);

    const reconnect = await sentOfType(rejoinConn, "reconnect");
    expect(reconnect).toBeDefined();
    expect(reconnect!.wireProtocolVersion).toBe(WIRE_PROTOCOL_VERSION);
    adapter.dispose();
  });
});

describe("P2P teammates projection retention", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  // Engine-authored 2HG membership map, verbatim from the
  // `teammates_survive_the_client_envelope` wire reading.
  const teammates = { 0: [1], 1: [0], 2: [3], 3: [2] };
  function teamState(label: string): GameState {
    return {
      ...remoteState(label),
      format_config: { team_based: true },
      derived: { teammates },
    } as unknown as GameState;
  }

  it("retains the engine teammates map across game_setup and state_update", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();

    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      revision: 1,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: teamState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    // Setup accepted: the setup promise settles, the seat is adopted, and no
    // refusal is emitted.
    await expect(adapter.initializeGame()).resolves.toBeDefined();
    expect(emitted).toHaveBeenCalledWith(
      expect.objectContaining({ type: "playerIdentity", playerId: 1 }),
    );
    expect(emitted).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );

    const setupState = await adapter.getState();
    expect(setupState.derived?.teammates).toEqual(teammates);
    expect(isTeammateSeat(setupState, 0, 1)).toBe(true);
    expect((setupState as unknown as { label: string }).label).toBe("setup");

    // The follow-up arm shares the same wholesale `cacheSnapshot`.
    await conn.simulateData({
      type: "state_update",
      revision: 2,
      state: teamState("update"),
      events: [],
      logEntries: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });

    // The update arm must EMIT the update snapshot: the `game_setup` arm emits
    // no `stateChanged`, so this single emission is attributable to the update
    // frame — an early-return there yields zero and fails the count.
    const stateChanged = emitted.mock.calls.filter(
      ([event]) => event.type === "stateChanged",
    );
    expect(stateChanged).toHaveLength(1);
    const updateSnapshot = stateChanged[0][0].snapshot;
    // A cache read would show the setup frame's label — this proves the assert
    // reads the EMITTED update snapshot, not the cached setup projection.
    expect((updateSnapshot.state as unknown as { label: string }).label).toBe(
      "update",
    );
    expect(updateSnapshot.state.derived?.teammates).toEqual(teammates);
    expect(isTeammateSeat(updateSnapshot.state, 0, 1)).toBe(true);
    adapter.dispose();
  });
});

describe("P2P own-touch receipt retention", () => {
  const receipt = { target: { object_id: 7, incarnation: 0 }, from_revision: 10 };

  it("retains own_touch on the host read", async () => {
    const priorGetState = mocks.getState.getMockImplementation();
    const { adapter } = makeHost(2);
    try {
      await adapter.initialize();
      const state = {
        ...remoteState("host-touch"),
        derived: { state_revision: 11, own_touch: receipt },
      } as unknown as GameState;
      mocks.getState.mockResolvedValue(state as never);
      expect((await adapter.getState()).derived?.own_touch).toEqual(receipt);
    } finally {
      if (priorGetState) mocks.getState.mockImplementation(priorGetState);
      adapter.dispose();
    }
  });

  it("retains own_touch on the guest across game_setup and state_update", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    await adapter.initialize();

    const setupState = {
      ...remoteState("setup"),
      derived: { state_revision: 11, own_touch: receipt },
    } as unknown as GameState;
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      revision: 1,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: setupState,
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await adapter.initializeGame();
    expect((await adapter.getState()).derived?.own_touch).toEqual(receipt);

    const updateReceipt = { target: { object_id: 9, incarnation: 1 }, from_revision: 20 };
    const updateState = {
      ...remoteState("update"),
      derived: { state_revision: 21, own_touch: updateReceipt },
    } as unknown as GameState;
    await conn.simulateData({
      type: "state_update",
      revision: 2,
      state: updateState,
      events: [],
      logEntries: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    const stateChanged = emitted.mock.calls.filter(
      ([event]) => event.type === "stateChanged",
    );
    expect(stateChanged).toHaveLength(1);
    expect(stateChanged[0][0].snapshot.state.derived?.own_touch).toEqual(updateReceipt);
    adapter.dispose();
  });
});

/**
 * The mocked boards stand for the engine's authoritative boards; the engine's
 * own proof of the touch receipt and a guest's laugh crossing it is the
 * integration test `crates/engine/tests/integration/touch_receipt.rs`.
 */
describe("P2P host touch receipt and a guest laugh", () => {
  const TOUCH_TARGET = { object_id: 7, incarnation: 0 };
  const TOUCH_RECEIPT = { target: TOUCH_TARGET, from_revision: 10 };
  const TOUCH_TRIGGER = buildStackEntry({ id: 2, source_id: 7 });
  const laughAction = {
    type: "UnAction",
    data: { action: { type: "PerformTell", data: { tell: { type: "Physical", data: "Laugh" } } } },
  } as GameAction;

  function board(
    label: string,
    revision: number,
    window: number,
    ownTouch?: typeof TOUCH_RECEIPT,
    offers: unknown[] = [],
    stack: unknown[] = [],
  ): GameState {
    const base = gameStateFactory.withPlayers(0, 1).priority(0).onTurn(2).build();
    return {
      ...base,
      phase: "PreCombatMain",
      marker: label,
      stack,
      derived: {
        ...base.derived,
        waiting_for_identity: "priority",
        priority_window_identity: window,
        state_revision: revision,
        ...(ownTouch ? { own_touch: ownTouch } : {}),
      },
      un_actions: {
        enabled_players: [0, 1],
        gotcha_offers: offers as never,
        touchable: [TOUCH_TARGET],
      },
    } as unknown as GameState;
  }

  function unActionType(action: unknown): string | undefined {
    if (typeof action !== "object" || action === null) return undefined;
    if (!("type" in action) || action.type !== "UnAction") return undefined;
    if (!("data" in action) || typeof action.data !== "object" || action.data === null) {
      return undefined;
    }
    const data = action.data;
    if (!("action" in data) || typeof data.action !== "object" || data.action === null) {
      return undefined;
    }
    const inner = data.action;
    return "type" in inner && typeof inner.type === "string" ? inner.type : undefined;
  }

  async function runFixture(withLaugh: boolean): Promise<void> {
    const before = board("before", 10, 0);
    const touched = board("touch", 11, 1, TOUCH_RECEIPT, [], [TOUCH_TRIGGER]);
    const laughed = board(
      "laugh",
      12,
      1,
      undefined,
      [{ id: 1, player: 0, source: TOUCH_TARGET, returns: TOUCH_TARGET }],
      [TOUCH_TRIGGER],
    );
    let current: GameState = before;
    const log: string[] = [];

    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises(10);

    const priorGetState = mocks.getState.getMockImplementation();
    const priorGetSnapshot = mocks.getSnapshot.getMockImplementation();
    const priorViewerSnapshot = mocks.getViewerSnapshot.getMockImplementation();
    const priorSubmitAction = mocks.submitAction.getMockImplementation();
    mocks.getState.mockImplementation(async () => current as never);
    mocks.getViewerSnapshot.mockImplementation(async () => ({
      state: current as never,
      actions: [],
      autoPassRecommended: false,
    }));
    // Log the snapshot read dispatch makes, not the host adapter's internal
    // reads while it broadcasts.
    let dispatchReading = false;
    const readSnapshot = adapter.getSnapshot.bind(adapter);
    adapter.getSnapshot = async () => {
      dispatchReading = true;
      try {
        return await readSnapshot();
      } finally {
        dispatchReading = false;
      }
    };
    mocks.getSnapshot.mockImplementation(async () => {
      if (dispatchReading) log.push("host read");
      return {
        state: current as never,
        legalResult: { actions: [], autoPassRecommended: false },
        seq: 1,
      };
    });
    mocks.submitAction.mockImplementation(async (...args: unknown[]) => {
      const [action, actor] = args;
      const actionType = unActionType(action);
      if (actionType === "TouchObject") {
        current = touched;
        log.push("touch applied");
        if (withLaugh) {
          // A real guest action frame, applied while the host's touch
          // submitAction is in flight and before dispatch reads the board.
          await guest.simulateData({
            type: "action",
            senderPlayerId: 1,
            action: laughAction,
          });
        }
        return {
          events: [{ type: "ObjectTouched", data: { player: actor, object_id: 7 } }],
          log_entries: [],
        } as never;
      }
      if (actionType === "PerformTell") {
        current = laughed;
        log.push("laugh applied");
        return {
          events: [{ type: "UnTellPerformed", data: { player: actor } }],
          log_entries: [],
        } as never;
      }
      return { events: [], log_entries: [] } as never;
    });

    const seat = document.createElement("div");
    seat.dataset.playSurface = "a";
    const content = document.createElement("div");
    const card = document.createElement("div");
    card.dataset.permanentCard = "7";
    card.dataset.objectIncarnation = "0";
    card.setAttribute(UN_TOUCH_ATTRIBUTE, "7");
    card.setAttribute(UN_TOUCH_INCARNATION_ATTRIBUTE, "0");
    const control = document.createElement("button");
    card.appendChild(control);
    content.appendChild(card);
    seat.appendChild(content);
    document.body.appendChild(seat);
    const tracker = trackSeatActivations(content);
    const releaseTouchTracking = retainTouchTracking();
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    useGameStore.setState({
      adapter,
      gameMode: "p2p-host",
      gameId: null,
      gameState: before,
      waitingFor: before.waiting_for,
      viewerInteraction: null,
      gameSessionGeneration: 1,
      pendingUndoId: null,
      rewindCount: 0,
      lastCommittedSeq: 0,
      events: [],
    } as never);
    const boardsAfterPress: GameState[] = [];
    let resolveBoard!: (state: GameState) => void;
    const boardCommitted = new Promise<GameState>((resolve) => {
      resolveBoard = resolve;
    });
    const unsubscribeBoard = useGameStore.subscribe((state, previous) => {
      if (!state.gameState || state.gameState === previous.gameState) return;
      boardsAfterPress.push(state.gameState);
      resolveBoard(state.gameState);
    });

    try {
      expect(control.dispatchEvent(new PointerEvent("pointerdown", {
        bubbles: true, cancelable: true, pointerId: 50, pointerType: "touch",
      }))).toBe(true);
      card.dispatchEvent(new PointerEvent("pointerover", {
        bubbles: true, pointerId: 50, pointerType: "touch",
      }));
      await boardCommitted;
      await flushPromises(10);

      const firstBoard = boardsAfterPress[0];
      expect(firstBoard).toBeDefined();
      if (withLaugh) {
        expect(log).toEqual(["touch applied", "laugh applied", "host read"]);
        expect(firstBoard).toBe(laughed);
        expect(firstBoard.stack).toEqual([TOUCH_TRIGGER]);
        expect(firstBoard.un_actions?.gotcha_offers).toHaveLength(1);
        expect(firstBoard.derived?.priority_window_identity).toBe(
          touched.derived?.priority_window_identity,
        );
        expect(firstBoard.derived?.state_revision).toBeGreaterThan(
          touched.derived?.state_revision ?? Number.MAX_SAFE_INTEGER,
        );
        expect(firstBoard.derived?.own_touch).toBeUndefined();
        expect(control.dispatchEvent(new PointerEvent("pointerup", {
          bubbles: true, cancelable: true, pointerId: 50, pointerType: "touch",
        }))).toBe(false);
        expect(control.dispatchEvent(new MouseEvent("click", {
          bubbles: true, cancelable: true, detail: 1,
        }))).toBe(false);
        expect(clicks).toBe(0);
      } else {
        expect(log).toEqual(["touch applied", "host read"]);
        expect(firstBoard).toBe(touched);
        expect(firstBoard.stack).toEqual([TOUCH_TRIGGER]);
        expect(firstBoard.derived?.own_touch).toEqual(TOUCH_RECEIPT);
        expect(control.dispatchEvent(new PointerEvent("pointerup", {
          bubbles: true, cancelable: true, pointerId: 50, pointerType: "touch",
        }))).toBe(true);
        expect(control.dispatchEvent(new MouseEvent("click", {
          bubbles: true, cancelable: true, detail: 1,
        }))).toBe(true);
        expect(clicks).toBe(1);
      }
    } finally {
      unsubscribeBoard();
      window.dispatchEvent(new PointerEvent("pointercancel", { bubbles: true, pointerId: 50 }));
      if (priorGetState) mocks.getState.mockImplementation(priorGetState);
      if (priorGetSnapshot) mocks.getSnapshot.mockImplementation(priorGetSnapshot);
      if (priorViewerSnapshot) mocks.getViewerSnapshot.mockImplementation(priorViewerSnapshot);
      if (priorSubmitAction) mocks.submitAction.mockImplementation(priorSubmitAction);
      releaseTouchTracking();
      tracker.dispose();
      seat.remove();
      adapter.dispose();
    }
  }

  it("accepts the clean press after its touch publishes the receipt", async () => {
    await runFixture(false);
  });

  it("refuses the same press after a guest laugh withdraws the receipt", async () => {
    await runFixture(false);
    await runFixture(true);
  });
});

/**
 * A frame the transport cannot deliver used to die in a `console.warn`,
 * leaving `initializeGame()` pending forever and the user unmessaged. The
 * answer is keyed on re-requestability, not on the cause: the host's redelivery
 * sweep heals a seated guest, `reconnect_ack` can be re-asked for exactly once,
 * and `game_setup` cannot be asked for at all.
 */
describe("P2P undeliverable frames", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  /** `RECONNECT_BACKOFF_MS[0]`, which `attemptReconnect(0)` waits out. */
  const FIRST_BACKOFF_MS = 1_000;

  /**
   * Not this suite's 0xff sentinel, so the decode stub throws — the production
   * shape of a corrupt frame, an envelope version only a newer peer writes, or
   * a `type` only a newer host sends. The guest's answer keys on the DROP, so
   * one fixture stands for every cause.
   */
  const undecodable = () => new Uint8Array([0x00, 0x01, 0x02]);

  /** `multiplayer:reconnectRejected.frameUndecodable`, rendered in English. */
  const FRAME_UNDECODABLE =
    "The host sent a message this client could not read. Refresh both windows and try again.";

  const setupFrame = () => ({
    type: "game_setup" as const,
    wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    assignedPlayerId: 1,
    playerToken: "seat-token",
    state: remoteState("setup"),
    events: [],
    legalActions: [],
    autoPassRecommended: false,
    manaPaymentShortcutActions: [],
  });

  const ackFrame = (label: string) => ({
    type: "reconnect_ack" as const,
    wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    assignedPlayerId: 1,
    state: remoteState(label),
    legalActions: [],
    autoPassRecommended: false,
    manaPaymentShortcutActions: [],
  });

  const stateFrame = (label: string) => ({
    type: "state_update" as const,
    state: remoteState(label),
    events: [],
    legalActions: [],
    autoPassRecommended: false,
    manaPaymentShortcutActions: [],
  });

  const sentOfType = async (conn: FakeDataConnection, type: string) =>
    (await conn.getSentMessages()).find(
      (m) => typeof m === "object" && m !== null && (m as { type: string }).type === type,
    ) as { type: string; reasonCode?: string } | undefined;

  /** A guest whose reconnect dials hand out fresh connections in order. */
  function makeGuest(playerToken?: string) {
    const conn = new FakeDataConnection();
    const dials: FakeOpenableConnection[] = [];
    const connect = vi.fn(() => {
      const dialled = new FakeOpenableConnection();
      dials.push(dialled);
      return dialled as unknown as DataConnection;
    });
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      { on() {}, off() {}, destroy() {}, connect } as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
      playerToken,
    );
    const emitted = vi.fn();
    adapter.onEvent(emitted);
    return { adapter, conn, dials, connect, emitted };
  }

  /** Drain one backoff step and complete the WebRTC open the redial awaits. */
  async function completeRedial(
    dials: FakeOpenableConnection[],
    index: number,
  ): Promise<FakeOpenableConnection> {
    await vi.advanceTimersByTimeAsync(FIRST_BACKOFF_MS);
    const dialled = dials[index];
    expect(dialled).toBeDefined();
    dialled.fireOpen();
    await vi.advanceTimersByTimeAsync(0);
    return dialled;
  }

  it("fails a tokenless guest's setup on the first undeliverable frame", async () => {
    const refused = makeGuest();
    await refused.adapter.initialize();
    const rejection = expect(refused.adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
      message: FRAME_UNDECODABLE,
    });

    await refused.conn.simulateData(undecodable());

    await rejection;
    expect(refused.emitted).toHaveBeenCalledWith({
      type: "reconnectFailed",
      reason: FRAME_UNDECODABLE,
    });
    // No retry is spent: only the accept path produces `game_setup`, so there
    // is nothing a re-dial could ask for.
    expect(refused.connect).not.toHaveBeenCalled();

    // Control: the identical adapter shape settles on a well-formed frame, so
    // the refusal above is the drop and not a guest that refuses everything.
    const seated = makeGuest();
    await seated.adapter.initialize();
    await seated.conn.simulateData(setupFrame());

    await expect(seated.adapter.initializeGame()).resolves.toBeDefined();
    expect(seated.emitted).toHaveBeenCalledWith(
      expect.objectContaining({ type: "playerIdentity" }),
    );
  });

  it("rejects a tokenless guest's setup when the initial host channel closes", async () => {
    const guest = makeGuest();
    await guest.adapter.initialize();
    const rejection = expect(guest.adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
      message: HOST_DISCONNECTED_BEFORE_SETUP,
    });

    guest.conn.simulateClose();

    await rejection;
    expect(guest.emitted).toHaveBeenCalledWith({
      type: "reconnectFailed",
      reason: HOST_DISCONNECTED_BEFORE_SETUP,
    });
    // A fresh guest has no token, so a redial cannot identify it to the host.
    expect(guest.connect).not.toHaveBeenCalled();
  });

  it("spends one retry per reconnect episode, and a decoded handshake restores the budget", async () => {
    const { adapter, conn, dials, emitted } = makeGuest("seat-token");
    await adapter.initialize();

    // Episode one: the drop closes the session and re-dials, re-sending
    // `reconnect` — the ask that can bring `reconnect_ack` back.
    await conn.simulateData(undecodable());
    const second = await completeRedial(dials, 0);
    expect(await sentOfType(second, "reconnect")).toBeDefined();

    await second.simulateData(ackFrame("episode-one"));
    await expect(adapter.initializeGame()).resolves.toBeDefined();
    expect(emitted).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );

    // The disconnect is what makes the next frame a SECOND episode: while
    // `authenticatedSession === second` every drop is the seated no-op below,
    // so the reset is observable only on a session that is unauthenticated
    // again. `attachSession` re-nulls it on every retry.
    second.simulateClose();
    const third = await completeRedial(dials, 1);
    expect(await sentOfType(third, "reconnect")).toBeDefined();

    // THE PROPERTY: episode two's first undeliverable frame closes and retries,
    // because the decoded ack put the budget back. Delete the reset in
    // `handleHostMessage` and this frame terminates the adapter instead.
    await third.simulateData(undecodable());
    const fourth = await completeRedial(dials, 2);
    expect(third.open).toBe(false);
    expect(await sentOfType(fourth, "reconnect")).toBeDefined();
    expect(emitted).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );

    // Reach-guard: the adapter is alive at the end, not merely quiet.
    emitted.mockClear();
    await fourth.simulateData(ackFrame("episode-two"));
    expect(emitted).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "stateChanged",
        snapshot: expect.objectContaining({ state: remoteState("episode-two") }),
      }),
    );
    adapter.dispose();
  });

  it("settles a token-bearing guest on the second undeliverable frame", async () => {
    const { adapter, conn, dials, emitted } = makeGuest("seat-token");
    await adapter.initialize();
    const rejection = expect(adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
      message: FRAME_UNDECODABLE,
    });

    await conn.simulateData(undecodable());
    // Reach-guard: the retry was really spent — the retry connection exists and
    // carries a re-sent `reconnect`. Without it, "the second frame terminates"
    // is also satisfied by a handler that never ran.
    const second = await completeRedial(dials, 0);
    expect(await sentOfType(second, "reconnect")).toBeDefined();

    // Hostile: a decodable frame this guest cannot USE must not restore the
    // budget. It reaches `handleHostMessage` and dies at the
    // unauthenticated-discard guard, which the reset sits below.
    await second.simulateData(stateFrame("discarded"));
    expect(emitted).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "stateChanged" }),
    );

    await second.simulateData(undecodable());

    await rejection;
    expect(emitted).toHaveBeenCalledWith({
      type: "reconnectFailed",
      reason: FRAME_UNDECODABLE,
    });
  });

  it("leaves a seated guest's undeliverable frame to the host's redelivery sweep", async () => {
    const { adapter, conn, connect, emitted } = makeGuest();
    await adapter.initialize();
    await conn.simulateData(setupFrame());
    await adapter.initializeGame();
    emitted.mockClear();

    await conn.simulateData(undecodable());

    expect(emitted).not.toHaveBeenCalled();
    expect(conn.open).toBe(true);
    expect(connect).not.toHaveBeenCalled();
    // Charges nothing: the counter is incremented below the seated guard, so a
    // mid-game drop cannot spend the budget a later reconnect needs.
    expect(
      (adapter as unknown as { undeliverableFramesSinceDecode: number })
        .undeliverableFramesSinceDecode,
    ).toBe(0);

    // The sweep's own resend still applies: healthy, not merely quiet.
    await conn.simulateData(stateFrame("swept"));
    expect(emitted).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "stateChanged",
        snapshot: expect.objectContaining({ state: remoteState("swept") }),
      }),
    );
  });

  it("ignores an undeliverable frame on a session the adapter has already replaced", async () => {
    const { adapter, conn, dials, emitted } = makeGuest("seat-token");
    await adapter.initialize();

    // Re-attach WITHOUT closing the first transport, so the superseded session
    // is still live and its own drop still reaches the adapter. Production
    // always closes first, which is why the identity guard needs its own
    // instrument rather than riding on `peer.ts`'s closed check.
    const redial = (adapter as unknown as {
      attemptReconnect(attemptIndex: number): Promise<void>;
    }).attemptReconnect(0);
    await vi.advanceTimersByTimeAsync(FIRST_BACKOFF_MS);
    const second = dials[0];
    expect(second).toBeDefined();
    second.fireOpen();
    await redial;
    await vi.advanceTimersByTimeAsync(0);

    await conn.simulateData(undecodable());

    expect(second.open).toBe(true);
    expect(emitted).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );
    // The live session's budget is untouched: its OWN first undeliverable frame
    // still buys a retry rather than terminating.
    await second.simulateData(undecodable());
    const third = await completeRedial(dials, 1);
    expect(await sentOfType(third, "reconnect")).toBeDefined();
    expect(emitted).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );
    adapter.dispose();
  });

  it("rejects a pre-identification connection whose first frame the host cannot decode", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();

    const hostile = new FakeOpenableConnection();
    emitConnection(hostile as unknown as DataConnection);
    hostile.fireOpen();
    await hostile.simulateData(undecodable());

    const rejected = await sentOfType(hostile, "reconnect_rejected");
    expect(rejected).toEqual(
      expect.objectContaining({ reasonCode: "first_message_invalid" }),
    );
    await vi.advanceTimersByTimeAsync(0);
    expect(hostile.open).toBe(false);

    // The host's ACTION is only half of it: relayed to a real tokenless guest,
    // that same frame is what releases the waiter this ticket left pending.
    const guest = makeGuest();
    await guest.adapter.initialize();
    const rejection = expect(guest.adapter.initializeGame()).rejects.toMatchObject({
      code: "P2P_REJECTED",
    });
    await guest.conn.simulateData(rejected);
    await rejection;
    expect(guest.emitted).toHaveBeenCalledWith(
      expect.objectContaining({ type: "reconnectFailed" }),
    );

    // Control: a decodable first message is seated, not rejected.
    const joiner = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await flushPromises(20);
    expect(await sentOfType(joiner, "reconnect_rejected")).toBeUndefined();
    expect(joiner.open).toBe(true);
    expect(adapter.getPlayerSlots()[1]?.kind.type).toBe("JoinedHuman");
    adapter.dispose();
  });

  it("gives a token-bearing guest the same rejection when its reconnect is undecodable", async () => {
    const { adapter, emitConnection } = makeResumedHost();
    await adapter.initialize();

    const garbled = new FakeOpenableConnection();
    emitConnection(garbled as unknown as DataConnection);
    garbled.fireOpen();
    await garbled.simulateData(undecodable());

    // The host answers a token-bearing guest exactly as a tokenless one, and
    // that is deliberate: `identified` flips only inside the one-shot
    // `onMessage`, which runs only on a decodable frame, so a frame the host
    // could not decode carries no token to tell the two apart.
    expect(await sentOfType(garbled, "reconnect_rejected")).toEqual(
      expect.objectContaining({ reasonCode: "first_message_invalid" }),
    );
    await vi.advanceTimersByTimeAsync(0);
    expect(garbled.open).toBe(false);
    expect(await sentOfType(garbled, "reconnect_ack")).toBeUndefined();

    // Control: the SAME token, decodable, is acknowledged and seated — the
    // rejection is caused by undecodability, not by the token.
    const clean = await joinGuest(emitConnection, {
      type: "reconnect",
      playerToken: "guest-token",
    });
    await flushPromises(20);
    expect(await sentOfType(clean, "reconnect_ack")).toBeDefined();
    expect(await sentOfType(clean, "reconnect_rejected")).toBeUndefined();
    adapter.dispose();
  });

  it("keeps a seated guest when an undeliverable frame arrives with its join", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();

    const joining = new FakeOpenableConnection();
    emitConnection(joining as unknown as DataConnection);
    joining.fireOpen();
    const okBytes = await encodeWireMessage({
      type: "guest_deck",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      deckData: { player: { main_deck: [], sideboard: [] } },
    } as P2PMessage);

    // One tick, no await between: `identified` flips on `peer.ts`'s dispatch
    // queue while the drop is reported on its recv queue, and awaiting the
    // join first drains the former so the two never interleave.
    const join = joining.simulateData(okBytes);
    const drop = joining.simulateData(undecodable());
    await Promise.all([join, drop]);
    await flushPromises(20);

    expect(adapter.getPlayerSlots()[1]?.kind.type).toBe("JoinedHuman");
    expect(joining.open).toBe(true);
    expect(await sentOfType(joining, "reconnect_rejected")).toBeUndefined();
    adapter.dispose();
  });
});

/**
 * #7924: the host's own screen must not depend on the guest fan-out.
 *
 * `broadcastStateUpdate` closes on `commitTerminalIfComplete`, fed by a host
 * snapshot read; on the guest-message paths that fan-out runs inside a `try`.
 * While the host's `stateChanged` came after it, that close rejecting froze
 * the host on a board its own engine had already advanced, and the acting
 * guest was told an applied action had failed. (`broadcastStateUpdateInner`'s
 * own per-seat viewer reads stopped being a rejection source when the
 * delivery contract isolated them, and so is the terminal close's own
 * per-recipient read. The eventual-delivery describe below owns that half.)
 *
 * Not the dead-channel case: `trySend` resolves `false` rather than rejecting
 * (`network/peer.ts:69-106`), so a broken link degrades the fan-out silently.
 *
 * Measured, so the claim stays honest: moving the emission back behind the
 * fan-out reds three of the four tests here — the ordering pair and the
 * unclosable-game test. The fourth pins a different guard, the swallowing
 * `try` inside `publishHostSnapshot`, and reds on its own probe: remove that
 * `try` and only that test falls.
 */
describe("P2PHostAdapter — host emission precedes the guest fan-out", () => {
  /**
   * Returns a reach guard: `consumed()` is true only if the scripted rejection
   * actually ran. Without it every assertion below is also the picture of a
   * completely healthy run, so an injection that silently stops being reached
   * would leave the test green and measuring nothing.
   *
   * Rejects the SECOND host snapshot read. The injection is POSITIONAL, and
   * the ordering under test decides which call that is: with the emission
   * first it is the terminal close's read, and with the emission moved back
   * behind the fan-out it becomes `publishHostSnapshot`'s own. That is exactly
   * why the pair discriminates.
   */
  function failTerminalCloseRead(): { consumed: () => boolean } {
    let reached = false;
    const m = mockGetSnapshot as unknown as {
      getMockImplementation: () => (() => Promise<unknown>) | undefined;
      mockImplementationOnce: (implementation: () => Promise<unknown>) => void;
    };
    const original = m.getMockImplementation()!;
    m.mockImplementationOnce(original);
    m.mockImplementationOnce(async () => {
      reached = true;
      throw new Error("terminal close read failed");
    });
    return { consumed: () => reached };
  }

  /** Same guard for the host's own snapshot read. */
  function failNextHostSnapshotRead(): { consumed: () => boolean } {
    let reached = false;
    (mockGetSnapshot as unknown as {
      mockImplementationOnce: (implementation: () => Promise<unknown>) => void;
    }).mockImplementationOnce(async () => {
      reached = true;
      throw new Error("host snapshot read failed");
    });
    return { consumed: () => reached };
  }

  it("still updates the host and does not reject the guest's applied action", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const events: Array<{ type: string }> = [];
    adapter.onEvent((e) => events.push(e));
    mockSubmitAction.mockClear();
    const injection = failTerminalCloseRead();

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    // The scripted failure actually happened,
    expect(injection.consumed()).toBe(true);
    // the engine applied the action,
    expect(mockSubmitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 1);
    // so the host's own screen must have advanced despite the fan-out,
    expect(events.some((e) => e.type === "stateChanged")).toBe(true);
    // and the guest must not hear that its applied action failed.
    const sent = await guest.getSentMessages();
    expect(sent.some((m) => {
      const type = (m as { type?: string }).type;
      return type === "action_rejected" || type === "action_failed";
    })).toBe(false);
    adapter.dispose();
  });

  it("still updates the host and does not reject the guest's applied interaction", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    const events: Array<{ type: string }> = [];
    adapter.onEvent((e) => events.push(e));
    mockSubmitInteraction.mockClear();
    const injection = failTerminalCloseRead();

    await guest.simulateData({
      type: "interaction",
      senderPlayerId: 1,
      requestId: 81,
      submission: {},
    });
    await flushPromises();

    expect(injection.consumed()).toBe(true);
    expect(mockSubmitInteraction).toHaveBeenCalled();
    expect(events.some((e) => e.type === "stateChanged")).toBe(true);
    const sent = await guest.getSentMessages();
    expect(sent).toContainEqual(expect.objectContaining({ type: "state_update", requestId: 81 }));
    expect(sent.some((m) => {
      const type = (m as { type?: string }).type;
      return type === "action_rejected" || type === "action_failed";
    })).toBe(false);
    adapter.dispose();
  });

  // The ordering must not starve the other side either: the host's own read
  // runs first, so a rejection there would stop the fan-out for an action the
  // engine has already applied — and the guest watchdog cannot recover a state
  // its adapter cache never held.
  it("still serves the guests when the host's own snapshot read fails", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();

    mockSubmitAction.mockClear();
    const before = (await guest.getSentMessages()).length;
    // `publishHostSnapshot` is the first `getSnapshot` caller after this point;
    // the fan-out's own per-guest transition projections still work.
    const injection = failNextHostSnapshotRead();

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    expect(injection.consumed()).toBe(true);
    expect(mockSubmitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 1);
    const sent = (await guest.getSentMessages()).slice(before);
    expect(sent.some((m) => (m as { type?: string }).type === "state_update")).toBe(true);
    expect(sent.some((m) => {
      const type = (m as { type?: string }).type;
      return type === "action_rejected" || type === "action_failed";
    })).toBe(false);
    adapter.dispose();
  });

  // The terminal close reads the HOST's own snapshot, and that read is not part
  // of the per-seat isolation — it decides whether the game closes at all. The
  // `try` this PR puts around the guest-path delivery would otherwise swallow
  // it, and nothing would ever retry: `terminalResult` stays null, so the sweep
  // has no statement to hand out, and a finished game produces no further
  // action to drive another close. Silent and final — so it has to surface,
  // while the guest's already-applied action still must not be rejected.
  it("reports an unclosable game when the terminal close cannot read the final state", async () => {
    const { adapter, emitConnection } = makeHost(2);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    const before = (await guest.getSentMessages()).length;
    (mockGetState as unknown as { mockResolvedValue: (v: unknown) => void }).mockResolvedValue({
      players: [],
      objects: {},
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    });
    const injection = failTerminalCloseRead();

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    expect(injection.consumed()).toBe(true);
    const typesOf = (list: unknown[]) => list.map((e) => (e as { type?: string }).type);
    expect(typesOf(events).filter((t) => t === "terminalUnavailable")).toHaveLength(1);
    // Not closed behind the host's back, and no seat was handed a statement.
    expect(typesOf(events).filter((t) => t === "terminalResult")).toHaveLength(0);
    const sent = (await guest.getSentMessages()).slice(before);
    expect(typesOf(sent).filter((t) => t === "terminal_result")).toHaveLength(0);
    // The PR's own contract still holds: the applied action is not rejected.
    expect(typesOf(sent).some((t) => t === "action_rejected" || t === "action_failed")).toBe(false);
    adapter.dispose();
  });
});

describe("P2PHostAdapter — native withheld delivery", () => {
  const REASON = "State update exceeds the delivery bound";
  const notice = (revision: number) => ({ revision, reason: REASON });
  const p2pNotice = (revision: number) => ({ revision, reason: P2P_WITHHELD_REASON });
  const GAME_FRAMES = new Set(["game_setup", "state_update", "state_withheld", "terminal_result"]);

  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  function snapshotOf(state: GameState): EngineSnapshot {
    return { state, legalResult: { actions: [], autoPassRecommended: false }, seq: 1 };
  }
  const withheldReport = (revision: number): WsAdapterEvent => ({ type: "stateDelivery", withheld: notice(revision) });
  const viewReport = (revision: number, label: string): WsAdapterEvent => ({
    type: "stateChanged",
    snapshot: snapshotOf(remoteState(label)),
    events: [],
    serverRevision: revision,
  });

  async function gameFrames(conn: FakeDataConnection): Promise<P2PMessage[]> {
    return ((await conn.getSentMessages()) as P2PMessage[]).filter((m) => GAME_FRAMES.has(m.type));
  }

  function track<T>(promise: Promise<T>): { settled: boolean; value?: T; error?: unknown } {
    const tracked: { settled: boolean; value?: T; error?: unknown } = { settled: false };
    promise.then(
      (value) => Object.assign(tracked, { settled: true, value }),
      (error: unknown) => Object.assign(tracked, { settled: true, error }),
    );
    return tracked;
  }

  /** A production `P2PGuestAdapter` that is fed the exact frames the host sent its seat. */
  async function realGuest() {
    const conn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      createFakePeer().peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const events: P2PAdapterEvent[] = [];
    guest.onEvent((event) => events.push(event));
    await guest.initialize();
    const feed = async (frames: P2PMessage[]) => {
      for (const frame of frames) await conn.simulateData(frame);
    };
    const acks = async () => ((await conn.getSentMessages()) as P2PMessage[])
      .filter((m): m is Extract<P2PMessage, { type: "state_ack" }> => m.type === "state_ack")
      .map((m) => m.revision);
    return { guest, conn, events, feed, acks };
  }

  const deliveries = (events: P2PAdapterEvent[]) => events.filter((e) => e.type === "stateDelivery");

  async function startMockedNativeGame(playerCount: 2 | 3, state = remoteState("started")) {
    const { adapter, emitConnection } = makeNativeHost(playerCount);
    const hostEvents: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => hostEvents.push(event));
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
      .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
    if (playerCount === 3) {
      nativeWebSocketMocks.initializePregame.mockResolvedValueOnce({
        ...NATIVE_GUEST_ATTACHMENT,
        playerId: 2,
        playerToken: "native-guest-2",
      });
    }
    await adapter.initialize();
    const guests: FakeOpenableConnection[] = [];
    for (let seat = 1; seat < playerCount; seat++) {
      guests.push(await joinGuest(emitConnection, {
        type: "guest_deck",
        deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
      }));
    }
    const start = adapter.initializeGame();
    await vi.waitFor(() => expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenCalledWith({ type: "Start" }));
    const seats = nativeWebSocketMocks.onEvent.mock.calls.map(([listener]) => listener as (event: WsAdapterEvent) => void);
    expect(seats).toHaveLength(playerCount);
    for (const seat of seats) seat({ type: "stateChanged", snapshot: snapshotOf(state), events: [], serverRevision: 1 });
    await start;
    for (const guest of guests) {
      await vi.waitFor(async () => expect((await gameFrames(guest)).map((m) => m.type)).toEqual(["game_setup"]));
    }
    hostEvents.length = 0;
    return { adapter, hostEvents, guests, seats };
  }

  it.each([
    { upstream: "ACTION_NOT_SENT", code: "ACTION_NOT_SENT" },
    { upstream: "WS_CLOSED", code: "ACTION_OUTCOME_UNKNOWN" },
  ])("keeps the guest Stop retry notice after upstream $upstream until the run ends", async ({ upstream, code }) => {
    const board = gameStateFactory.withPlayers(0, 1).onTurn(3).priority(1).build();
    const armed: GameState = {
      ...board,
      auto_pass: { 1: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
    };
    const ended = { ...armed, auto_pass: {} };
    const { adapter, guests: [conn], seats } = await startMockedNativeGame(2, armed);
    const real = await realGuest();
    const store = useGameStore.getState();
    const toast = useAppNotificationStore.getState();
    const { activePlayerId, setActivePlayerId } = useMultiplayerStore.getState();
    const unsubscribe = real.guest.onEvent((event) => {
      if (event.type === "stateChanged") void processRemoteUpdate(event.snapshot, event.events, event.logEntries);
    });
    abandonPendingDispatches();
    store.reset();
    toast.clearNotification();
    setActivePlayerId(1);
    try {
      await real.feed(await gameFrames(conn));
      await real.guest.initializeGame();
      useGameStore.setState({ adapter: real.guest, gameMode: "p2p-join" });
      store.commitEngineSnapshot(await real.guest.getSnapshot());

      nativeWebSocketMocks.submitAction.mockRejectedValueOnce(new AdapterError(upstream, "Upstream action failed", true));
      const action = { type: "CancelAutoPass" } as const;
      const stopped = dispatchAction(action, 1).catch((error: unknown) => error);
      const requestId = await lastRequestId(real.conn, "action");
      const request = (await real.conn.getSentMessages() as P2PMessage[]).find((frame) =>
        frame.type === "action" && frame.requestId === requestId);
      expect(request).toMatchObject({ type: "action", action, senderPlayerId: 1 });
      await conn.simulateData(request);
      const failureFrame = async () => (await conn.getSentMessages() as P2PMessage[])
        .find((frame) => frame.type === "action_failed" && frame.requestId === requestId);
      await vi.waitFor(async () => expect(await failureFrame()).toBeDefined());
      await real.conn.simulateData(await failureFrame());

      expect(nativeWebSocketMocks.submitAction).toHaveBeenCalledExactlyOnceWith(1, action, 1);
      expect(conn.open && real.conn.open).toBe(true);
      expect(await stopped).toMatchObject({ code });
      expect(useGameStore.getState().gameState?.auto_pass).toEqual(armed.auto_pass);
      expect(useAppNotificationStore.getState().notification).toMatchObject({
        title: i18n.t("actionError.stopUnconfirmed"),
        description: i18n.t("actionError.stopAgain"),
        persistent: true,
      });

      for (const seat of seats) seat({ type: "stateChanged", snapshot: snapshotOf(ended), events: [], serverRevision: 2 });
      await vi.waitFor(async () => expect((await gameFrames(conn)).at(-1)).toMatchObject({ type: "state_update", revision: 2 }));
      await real.feed((await gameFrames(conn)).slice(-1));
      await vi.waitFor(() => expect(useGameStore.getState().gameState?.auto_pass).toEqual({}));
      expect(useAppNotificationStore.getState().notification).toBeNull();
    } finally {
      unsubscribe();
      abandonPendingDispatches();
      real.guest.dispose();
      adapter.dispose();
      store.reset();
      useMultiplayerStore.setState({ activePlayerId });
      toast.clearNotification();
    }
  });

  /** Advance one redelivery sweep, then wait for `check` on real time without reaching the next tick. */
  async function sweepAndWaitFor(check: () => void | Promise<void>): Promise<void> {
    await vi.advanceTimersByTimeAsync(5_000);
    await vi.waitFor(check, { interval: 10, timeout: 2_000 });
  }

  it("settles guest actions withheld for every seat, through consecutive revisions, until a view clears it", async () => {
    const { adapter, hostEvents, guests: [conn], seats } = await startMockedNativeGame(2);
    const real = await realGuest();
    try {
      await real.feed(await gameFrames(conn));
      await real.guest.initializeGame();
      real.events.length = 0;

      for (const revision of [2, 3]) {
        const submitted = deferred<{ events: [] }>();
        nativeWebSocketMocks.submitAction.mockImplementationOnce(async () => submitted.promise);
        const parked = track(real.guest.submitAction({ type: "PassPriority" }, 1));
        const requestId = await lastRequestId(real.conn, "action", revision - 2);
        const sending = conn.simulateData({ type: "action", senderPlayerId: 1, requestId, action: { type: "PassPriority" } });
        await flushPromises(30);
        nativeWebSocketMocks.settledRevisions.set(1, revision);
        for (const seat of seats) seat(withheldReport(revision));
        submitted.resolve({ events: [] });
        await sending;
        await vi.waitFor(async () => expect(await gameFrames(conn)).toHaveLength(revision));
        const frame = (await gameFrames(conn))[revision - 1];
        expect(frame).toMatchObject({ type: "state_withheld", revision });
        expect(frame).not.toHaveProperty("reason");
        await real.feed([frame]);
        await flushPromises();
        expect(parked).toEqual({ settled: true, value: { events: [], log_entries: [], delivery: "withheld" } });
        expect(await real.acks()).toContain(revision);
      }
      expect((await gameFrames(conn)).map((m) => m.type)).toEqual(["game_setup", "state_withheld", "state_withheld"]);
      expect(deliveries(real.events)).toEqual([
        { type: "stateDelivery", withheld: p2pNotice(2) },
        { type: "stateDelivery", withheld: p2pNotice(3) },
      ]);
      expect(deliveries(hostEvents)).toEqual([
        { type: "stateDelivery", withheld: p2pNotice(2) },
        { type: "stateDelivery", withheld: p2pNotice(3) },
      ]);
      expect(hostEvents.some((e) => e.type === "stateChanged")).toBe(false);

      // Both notices were acked, so the sweep owes the seat nothing (V3 is the unacked pair).
      await vi.advanceTimersByTimeAsync(2 * 5_000);
      await flushPromises(20);
      expect(await gameFrames(conn)).toHaveLength(3);

      for (const seat of seats) seat(viewReport(4, "delivered"));
      await vi.waitFor(async () => expect(await gameFrames(conn)).toHaveLength(4));
      const delivered = (await gameFrames(conn))[3];
      expect(delivered).toMatchObject({ type: "state_update", revision: 4 });
      await real.feed([delivered]);
      expect(deliveries(real.events).slice(-1)[0]).toEqual({ type: "stateDelivery", withheld: null });
      expect(hostEvents.slice(-2).map((e) => e.type === "stateDelivery" ? `stateDelivery:${e.withheld}` : e.type))
        .toEqual(["stateDelivery:null", "stateChanged"]);
    } finally {
      real.guest.dispose();
      adapter.dispose();
    }
  });

  it("carries a saying's ownership from the submitting seat's withheld reply into the fan-out", async () => {
    const { adapter, guests: [conn], seats } = await startMockedNativeGame(2);
    const real = await realGuest();
    try {
      await real.feed(await gameFrames(conn));
      await real.guest.initializeGame();

      // Park the guest's ordinary submission at the host as well as on the
      // guest, so the saying's withheld reply has a real command to leave
      // waiting and the command's own reply is what settles it.
      const submitted = deferred<{ events: [] }>();
      nativeWebSocketMocks.submitAction.mockImplementationOnce(async () => submitted.promise);
      const parked = track(real.guest.submitAction({ type: "PassPriority" }, 1));
      const requestId = await lastRequestId(real.conn, "action");
      const sending = conn.simulateData({ type: "action", senderPlayerId: 1, requestId, action: { type: "PassPriority" } });
      await flushPromises(30);

      // Only the submitting seat's client matched the saying's command, so only
      // its withheld notice is marked; the host seat's view of the same
      // revision is an ordinary-looking publication.
      seats[0](viewReport(2, "host view"));
      seats[1]({ type: "stateDelivery", withheld: notice(2), saying: true });
      await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0])
        .toMatchObject({ type: "state_withheld", revision: 2 }));
      const sayingFrame = (await gameFrames(conn)).slice(-1)[0];
      expect(sayingFrame).toMatchObject({ saying: true });
      await real.feed([sayingFrame]);
      await flushPromises();
      expect(parked.settled).toBe(false);

      // The parked submission's own (unmarked) reply still settles it.
      nativeWebSocketMocks.settledRevisions.set(1, 3);
      for (const seat of seats) seat(withheldReport(3));
      submitted.resolve({ events: [] });
      await sending;
      await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0])
        .toMatchObject({ type: "state_withheld", revision: 3 }));
      const ownFrame = (await gameFrames(conn)).slice(-1)[0];
      expect(ownFrame).not.toHaveProperty("saying");
      await real.feed([ownFrame]);
      await flushPromises();
      expect(parked).toEqual({ settled: true, value: { events: [], log_entries: [], delivery: "withheld" } });
    } finally {
      real.guest.dispose();
      adapter.dispose();
    }
  });

  it("delivers the host's view while the guest's is withheld at the same revision", async () => {
    const { adapter, hostEvents, guests: [conn], seats } = await startMockedNativeGame(2);
    try {
      seats[0](viewReport(2, "host view"));
      seats[1](withheldReport(2));
      await vi.waitFor(() => expect(hostEvents.some((e) => e.type === "stateChanged")).toBe(true));
      expect(deliveries(hostEvents)).toEqual([]);
      await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0]).toMatchObject({ type: "state_withheld", revision: 2 }));
    } finally {
      adapter.dispose();
    }
  });

  it("delivers the guest's view while the host's is withheld at a live revision", async () => {
    const { adapter, hostEvents, guests: [conn], seats } = await startMockedNativeGame(2);
    try {
      seats[0](withheldReport(2));
      seats[1](viewReport(2, "guest view"));
      await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0]).toMatchObject({ type: "state_update", revision: 2 }));
      await vi.waitFor(() => expect(deliveries(hostEvents)).toEqual([{ type: "stateDelivery", withheld: p2pNotice(2) }]));
      expect(hostEvents.some((e) => e.type === "stateChanged" || e.type === "terminalUnavailable")).toBe(false);
      expect((adapter as unknown as { terminalResult: unknown }).terminalResult).toBeNull();
    } finally {
      adapter.dispose();
    }
  });

  it("withholds only the seat whose frame was withheld at a three-seat table", async () => {
    const { adapter, hostEvents, guests: [first, second], seats } = await startMockedNativeGame(3);
    try {
      seats[0](viewReport(2, "host view"));
      seats[1](viewReport(2, "guest 1 view"));
      seats[2](withheldReport(2));
      await vi.waitFor(async () => expect((await gameFrames(first)).slice(-1)[0]).toMatchObject({ type: "state_update", revision: 2 }));
      await vi.waitFor(async () => expect((await gameFrames(second)).slice(-1)[0]).toMatchObject({ type: "state_withheld", revision: 2 }));
      await vi.waitFor(() => expect(hostEvents.some((e) => e.type === "stateChanged")).toBe(true));
    } finally {
      adapter.dispose();
    }
  });

  it("resends a lost notice as the notice, not the seat's older board", async () => {
    const { adapter, guests: [conn], seats } = await startMockedNativeGame(2);
    try {
      conn.stopAcking();
      seats[0](viewReport(2, "host view"));
      seats[1](withheldReport(2));
      await vi.waitFor(async () => expect(await gameFrames(conn)).toHaveLength(2));
      await sweepAndWaitFor(async () => expect(await gameFrames(conn)).toHaveLength(3));
      expect((await gameFrames(conn))[2]).toMatchObject({ type: "state_withheld", revision: 2 });
      expect((await gameFrames(conn))[2]).not.toHaveProperty("reason");

      await conn.simulateData({ type: "state_ack", revision: 2 });
      await vi.advanceTimersByTimeAsync(5_000);
      await flushPromises(20);
      expect(await gameFrames(conn)).toHaveLength(3);
    } finally {
      adapter.dispose();
    }
  });

  it("redelivers a view, not a stale notice, once the seat was delivered a later revision", async () => {
    const { adapter, guests: [conn], seats } = await startMockedNativeGame(2);
    try {
      seats[0](viewReport(2, "host view"));
      seats[1](withheldReport(2));
      await vi.waitFor(async () => expect(conn.acksSent.slice(-1)[0]).toMatchObject({ type: "state_ack", revision: 2 }));
      conn.stopAcking();
      for (const seat of seats) seat(viewReport(3, "delivered"));
      await vi.waitFor(async () => expect(await gameFrames(conn)).toHaveLength(3));
      await sweepAndWaitFor(async () => expect(await gameFrames(conn)).toHaveLength(4));
      expect((await gameFrames(conn))[3]).toMatchObject({ type: "state_update", revision: 3 });
    } finally {
      adapter.dispose();
    }
  });

  it("keeps a withheld seat's notice through another seat's concede reconciliation", async () => {
    const { adapter, guests: [first, second], seats } = await startMockedNativeGame(3);
    const bridge = (adapter as unknown as {
      nativeBridge: { reconcileConcede: (pid: number) => Promise<unknown> };
    }).nativeBridge;
    try {
      second.stopAcking();
      seats[0](viewReport(2, "host view"));
      seats[1](viewReport(2, "guest 1 view"));
      seats[2](withheldReport(2));
      await vi.waitFor(async () => expect((await gameFrames(second)).slice(-1)[0]).toMatchObject({ type: "state_withheld", revision: 2 }));
      first.simulateClose();
      await flushPromises(20);
      // The bridge's last view for seat 2 is still its revision-1 board.
      vi.spyOn(bridge, "reconcileConcede").mockResolvedValue({
        snapshot: snapshotOf(remoteState("guest 1 view")),
        events: [],
        revision: 2,
      });
      nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_GUEST_ATTACHMENT);
      nativeWebSocketMocks.submitAction.mockRejectedValueOnce(new Error("response lost after send"));
      await adapter.concedeDisconnected(1);
      expect(bridge.reconcileConcede).toHaveBeenCalledWith(1);

      const before = (await gameFrames(second)).length;
      await sweepAndWaitFor(async () => expect((await gameFrames(second)).length).toBeGreaterThan(before));
      expect((await gameFrames(second)).slice(before)).toEqual([
        expect.objectContaining({ type: "state_withheld", revision: 2 }),
      ]);
    } finally {
      adapter.dispose();
    }
  });

  it("fans a terminal concede's notice, not the older board, out to a withheld seat", async () => {
    const { adapter, guests: [first, second], seats } = await startMockedNativeGame(3);
    const bridge = (adapter as unknown as { nativeBridge: { reconcileConcede: (pid: number) => Promise<unknown> } })
      .nativeBridge;
    const terminal: EngineSnapshot = snapshotOf({
      ...remoteState("terminal"),
      eliminated_players: [1],
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState);
    try {
      second.stopAcking();
      first.simulateClose();
      await flushPromises(20);
      // Seat 1's reattachment holds revision 2 back, so the concede, not the fan-out, delivers it.
      vi.spyOn(bridge, "reconcileConcede").mockImplementation(async () => {
        seats[0]({ type: "stateChanged", snapshot: terminal, events: [], serverRevision: 2 });
        seats[2](withheldReport(2));
        return { snapshot: terminal, events: [], revision: 2 };
      });
      nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_GUEST_ATTACHMENT);
      nativeWebSocketMocks.submitAction.mockRejectedValueOnce(new Error("response lost after send"));
      const before = (await gameFrames(second)).length;
      await adapter.concedeDisconnected(1);
      expect(bridge.reconcileConcede).toHaveBeenCalledWith(1);

      const sent = (await gameFrames(second)).slice(before);
      expect(sent).toContainEqual(expect.objectContaining({ type: "state_withheld", revision: 2 }));
      expect(sent.filter((m) => m.type === "state_update").map((m) => (m as { state: { label?: string } }).state.label))
        .not.toContain("started");
    } finally {
      adapter.dispose();
    }
  });

  describe("when the host was withheld at the terminal a later concede reconciliation reads", () => {
    const terminal: EngineSnapshot = snapshotOf({
      ...remoteState("terminal"),
      eliminated_players: [1],
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    } as unknown as GameState);
    const terminalDelivery = (pid: number) => ({
      key: {},
      terminalRevision: 2,
      deliveryId: `delivery-${pid}`,
      credential: `credential-${pid}`,
      display: { winner: 0, reason: "Full terminal reason" },
      finalView: terminal.state,
    }) as unknown as FullTerminalDelivery;
    const label = (e: P2PAdapterEvent) =>
      e.type === "stateDelivery" ? `stateDelivery:${e.withheld ? "notice" : "null"}` : e.type;

    /** Seat 1 drops; reconciling its unknown Concede lands GameOver at revision 2, where the host's frame was withheld. */
    async function concedeIntoWithheldHostTerminal() {
      const { adapter, hostEvents, guests: [first], seats } = await startMockedNativeGame(3);
      const bridge = (adapter as unknown as { nativeBridge: { reconcileConcede: (pid: number) => Promise<unknown> } })
        .nativeBridge;
      const commits = vi.spyOn(
        adapter as unknown as { commitTerminalIfComplete: () => Promise<boolean> },
        "commitTerminalIfComplete",
      );
      nativeTerminalMocks.bootstrap.mockImplementation(async (_url, _key, playerToken) =>
        ({ "native-guest-token": terminalDelivery(1), "native-guest-2": terminalDelivery(2) })[playerToken ?? ""] ?? null);
      first.simulateClose();
      await flushPromises(20);
      vi.spyOn(bridge, "reconcileConcede").mockImplementation(async () => {
        seats[0](withheldReport(2));
        // Seat 1's reattachment for the Concede reports too, so the barrier releases revision 2 here.
        const calls = nativeWebSocketMocks.onEvent.mock.calls;
        const reattached = calls[calls.length - 1][0] as (event: WsAdapterEvent) => void;
        for (const seat of [reattached, seats[2]]) seat({ type: "stateChanged", snapshot: terminal, events: [], serverRevision: 2 });
        seats[0]({ type: "terminalDelivery", delivery: terminalDelivery(0) } as unknown as WsAdapterEvent);
        await vi.waitFor(() => expect(commits).toHaveBeenCalledTimes(1));
        await commits.mock.results[0].value;
        return { snapshot: terminal, events: [], revision: 2 };
      });
      nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_GUEST_ATTACHMENT);
      nativeWebSocketMocks.submitAction.mockRejectedValueOnce(new Error("response lost after send"));
      await adapter.concedeDisconnected(1);
      await flushPromises(20);
      return { adapter, hostEvents, commits };
    }

    it("retries a failed commit instead of re-announcing the notice over the terminal", async () => {
      terminalMocks.commitP2PTerminalResult.mockResolvedValueOnce(false);
      const { adapter, hostEvents, commits } = await concedeIntoWithheldHostTerminal();
      try {
        expect(hostEvents).toContainEqual(expect.objectContaining({ type: "playerConceded", playerId: 1 }));
        expect(hostEvents.filter((e) => e.type === "stateDelivery" || e.type === "stateChanged").map(label))
          .toEqual(["stateDelivery:notice", "stateDelivery:null", "stateChanged"]);
        expect(commits).toHaveBeenCalledTimes(2);
        expect(terminalMocks.commitP2PTerminalResult).toHaveBeenCalledTimes(2);
        expect((adapter as unknown as { terminalResult: { revision: number } | null }).terminalResult?.revision).toBe(2);
      } finally {
        adapter.dispose();
      }
    });

    it("does not re-announce the notice over a committed terminal", async () => {
      const { adapter, hostEvents, commits } = await concedeIntoWithheldHostTerminal();
      try {
        expect(hostEvents).toContainEqual(expect.objectContaining({ type: "playerConceded", playerId: 1 }));
        expect(hostEvents.filter((e) => e.type === "stateDelivery" || e.type === "stateChanged").map(label))
          .toEqual(["stateDelivery:notice", "stateDelivery:null", "stateChanged"]);
        expect(commits).toHaveBeenCalledTimes(2);
        expect(terminalMocks.commitP2PTerminalResult).toHaveBeenCalledTimes(1);
      } finally {
        adapter.dispose();
      }
    });
  });

  describe("at the GameOver revision", () => {
    // The commitment digest is a real macrotask; leave headroom for a loaded runner.
    const TERMINAL_WAIT = { interval: 10, timeout: 2_000 };
    const fullKey = { game_code: "WITHHELD", generation: 1 };
    const token = (pid: number) => `withheld-native-${pid}`;
    const finalView = (pid: number) => ({
      ...remoteState(`final view ${pid}`),
      players: [
        { id: 0, life: 20 },
        { id: 1, life: 20 },
      ],
      battlefield: [],
      stack: [],
      exile: [],
      waiting_for: { type: "GameOver", data: { winner: 0 } },
      filteredFor: pid,
    }) as unknown as GameState;
    const delivery = (pid: number, view: GameState | undefined): FullTerminalDelivery => ({
      key: fullKey,
      terminalRevision: 2,
      deliveryId: `delivery-${pid}`,
      credential: `credential-${pid}`,
      display: { winner: 0, reason: "Full terminal reason" },
      ...(view ? { finalView: view } : {}),
    });

    async function startRealNativeGame(gameId: string, correlated = false) {
      nativeWebSocketMocks.real = true;
      const { adapter, emitConnection } = makeNativeHost(2, { gameId, roomCode: "ABCDE" });
      const events: P2PAdapterEvent[] = [];
      adapter.onEvent((event) => events.push(event));
      const attach = async (pid: number) => {
        await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(pid + 1));
        const socket = AuditSocket.sockets[pid];
        await flushPromises(20);
        socket.frame("ServerHello", {
          server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full",
          ...(correlated ? { command_correlation: "CommandIdV1" } : {}),
        });
        await vi.waitFor(() => expect(socket.sent.length).toBeGreaterThan(0));
        socket.frame("SessionAttached", { game_code: fullKey.game_code, player_id: pid, player_token: token(pid), full_key: fullKey });
        for (const s of AuditSocket.sockets) s.frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
      };
      const init = adapter.initialize();
      await attach(0);
      await init;
      const joining = joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Plains"], sideboard: [] } } });
      await attach(1);
      const conn = await joining;
      const start = adapter.initializeGame();
      await vi.waitFor(() => expect(AuditSocket.sockets[0].sent.some((m) => m.type === "SeatMutate")).toBe(true));
      for (const [pid, s] of AuditSocket.sockets.entries()) {
        s.frame("GameStarted", { state_revision: 1, state: remoteState("live"), your_player: pid, full_key: fullKey });
      }
      AuditSocket.sockets[0].frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
      await start;
      await vi.waitFor(async () => expect((await gameFrames(conn)).map((m) => m.type)).toEqual(["game_setup"]));
      events.length = 0;
      const [hostSocket, guestSocket] = AuditSocket.sockets;
      return { adapter, events, conn, hostSocket, guestSocket };
    }

    function serveDeliveries(byPid: Map<number, FullTerminalDelivery>): void {
      nativeTerminalMocks.bootstrap.mockImplementation(async (_url, _key, playerToken) =>
        [...byPid].find(([pid]) => token(pid) === playerToken)?.[1] ?? null);
    }
    const withheldFrame = (socket: AuditSocket) => socket.frame("StateWithheld", {
      full_key: fullKey,
      state_revision: 2,
      withheld: { type: "StateUpdate" },
      reason: REASON,
    });
    const stateFrame = (socket: AuditSocket, state: GameState) =>
      socket.frame("StateUpdate", { state_revision: 2, state, events: [], full_key: fullKey });
    const terminalFrame = (socket: AuditSocket, terminal: FullTerminalDelivery) =>
      socket.frame("TerminalResult", { delivery: terminal });
    const hostTerminal = (adapter: P2PHostAdapter) =>
      (adapter as unknown as { terminalResult: { revision: number } | null }).terminalResult;
    const label = (e: P2PAdapterEvent) => e.type === "stateDelivery" ? `stateDelivery:${e.withheld ? "notice" : "null"}` : e.type;

    /** Feed the guest's frames to a real guest and wait for its terminal outcome. */
    async function settleRealGuest(frames: P2PMessage[]) {
      const real = await realGuest();
      await real.feed(frames);
      await vi.waitFor(
        () => expect(real.events.some((e) => e.type === "terminalResult" || e.type === "terminalUnavailable")).toBe(true),
        TERMINAL_WAIT,
      );
      real.guest.dispose();
      return real.events;
    }

    it("commits when the guest was withheld, sending its final view before its statement", async () => {
      const { adapter, events, conn, hostSocket, guestSocket } = await startRealNativeGame("withheld-guest");
      try {
        const hostFinal = finalView(0);
        const guestFinal = finalView(1);
        const byPid = new Map([[0, delivery(0, hostFinal)], [1, delivery(1, guestFinal)]]);
        serveDeliveries(byPid);
        withheldFrame(guestSocket);
        stateFrame(hostSocket, hostFinal);
        terminalFrame(guestSocket, byPid.get(1)!);
        terminalFrame(hostSocket, byPid.get(0)!);

        await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0]?.type).toBe("terminal_result"), TERMINAL_WAIT);
        expect(hostTerminal(adapter)?.revision).toBe(2);
        expect(events.some((e) => e.type === "terminalUnavailable")).toBe(false);
        const frames = await gameFrames(conn);
        expect(frames.slice(1).map((m) => m.type)).toEqual(["state_withheld", "state_update", "terminal_result"]);
        expect(frames[1]).toMatchObject({ type: "state_withheld", revision: 2 });
        expect(frames[2]).toMatchObject({ revision: 2, state: guestFinal });
        expect((frames[3] as Extract<P2PMessage, { type: "terminal_result" }>).result.finalStateCommitment)
          .toBe(await p2pFinalStateCommitment(guestFinal));
        const bridge = (adapter as unknown as {
          nativeBridge: { retainedTerminalView: (pid: number) => { revision: number; snapshot: EngineSnapshot } | null };
        }).nativeBridge;
        expect(bridge.retainedTerminalView(1)).toMatchObject({ revision: 2, snapshot: { state: guestFinal } });

        const guestEvents = await settleRealGuest(frames);
        expect(guestEvents.filter((e) => e.type === "stateDelivery" || e.type.startsWith("terminal")).map(label))
          .toEqual(["stateDelivery:notice", "stateDelivery:null", "terminalResult"]);
      } finally {
        adapter.dispose();
      }
    });

    it("settles the submitting guest from the terminal replacement view when its withheld notice is lost", async () => {
      const { adapter, conn, hostSocket, guestSocket } = await startRealNativeGame("withheld-command", true);
      const real = await realGuest();
      try {
        await real.feed(await gameFrames(conn));
        await real.guest.initializeGame();
        conn.stopAcking();
        conn.stopReceipting();
        conn.sent.length = 0;
        const order: string[] = [];
        real.guest.onEvent((event) => {
          if (event.type === "terminalResult") order.push("terminalResult");
        });
        const pending = real.guest.submitAction({ type: "PassPriority" }, 1);
        const resolved = vi.fn(() => { order.push("resolved"); });
        const rejected = vi.fn();
        void pending.then(resolved, rejected);
        const requestId = await lastRequestId(real.conn, "action");
        const request = ((await real.conn.getSentMessages()) as P2PMessage[]).find((frame) =>
          frame.type === "action" && frame.requestId === requestId);
        expect(request).toBeDefined();
        const sending = conn.simulateData(request);
        await vi.waitFor(() => expect(guestSocket.sent.some((frame) => frame.type === "Action")).toBe(true));
        const command = guestSocket.sent.find((frame) => frame.type === "Action");
        if (typeof command?.command_id !== "number") throw new Error("Missing loopback command id");
        const hostFinal = finalView(0);
        const guestFinal = finalView(1);
        const byPid = new Map([[0, delivery(0, hostFinal)], [1, delivery(1, guestFinal)]]);
        serveDeliveries(byPid);
        guestSocket.frame("StateWithheld", {
          full_key: fullKey, state_revision: 2, withheld: { type: "StateUpdate" }, reason: REASON,
        }, command.command_id);
        stateFrame(hostSocket, hostFinal);
        await sending;
        await vi.waitFor(async () => expect(await gameFrames(conn)).toContainEqual(expect.objectContaining({
          type: "state_withheld", revision: 2, requestId,
        })));
        expect(resolved).not.toHaveBeenCalled();
        terminalFrame(guestSocket, byPid.get(1)!);
        terminalFrame(hostSocket, byPid.get(0)!);
        await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0]?.type).toBe("terminal_result"), TERMINAL_WAIT);
        const frames = await gameFrames(conn);
        expect(frames.map((frame) => frame.type)).toEqual(["state_withheld", "state_update", "terminal_result"]);
        // Never deliver the correlated notice. Apply and ACK only the final view.
        await real.feed(frames.filter((frame) => frame.type === "state_update"));
        for (const ack of (await real.conn.getSentMessages()) as P2PMessage[]) {
          if (ack.type === "state_ack" && ack.revision === 2) await conn.simulateData(ack);
        }
        await real.feed(frames.filter((frame) => frame.type === "terminal_result"));
        await vi.waitFor(() => expect(real.events.some((event) => event.type === "terminalResult")).toBe(true), TERMINAL_WAIT);
        expect(resolved).toHaveBeenCalledExactlyOnceWith({ events: [], log_entries: undefined });
        expect(rejected).not.toHaveBeenCalled();
        expect(order).toEqual(["resolved", "terminalResult"]);
        expect((await real.guest.getSnapshot()).state).toEqual(guestFinal);
        expect(real.events.some((event) => event.type === "terminalUnavailable")).toBe(false);
      } finally {
        real.guest.dispose();
        adapter.dispose();
      }
    });

    it.each(["guest view first", "host terminal first"] as const)(
      "commits from the host's Full delivery when the host was withheld (%s)",
      async (order) => {
        const { adapter, events, conn, hostSocket, guestSocket } = await startRealNativeGame(`withheld-host-${order}`);
        try {
          const hostFinal = finalView(0);
          const guestFinal = finalView(1);
          const byPid = new Map([[0, delivery(0, hostFinal)], [1, delivery(1, guestFinal)]]);
          serveDeliveries(byPid);
          withheldFrame(hostSocket);
          if (order === "host terminal first") {
            terminalFrame(hostSocket, byPid.get(0)!);
            await flushPromises(20);
            stateFrame(guestSocket, guestFinal);
            terminalFrame(guestSocket, byPid.get(1)!);
          } else {
            stateFrame(guestSocket, guestFinal);
            // The terminal arrives after the revision's fan-out has completed.
            await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0]).toMatchObject({ type: "state_update", revision: 2 }));
            terminalFrame(guestSocket, byPid.get(1)!);
            terminalFrame(hostSocket, byPid.get(0)!);
          }

          await vi.waitFor(() => expect(events.some((e) => e.type === "terminalResult")).toBe(true), TERMINAL_WAIT);
          expect(hostTerminal(adapter)?.revision).toBe(2);
          expect(events.filter((e) => e.type !== "playerLatencies").map(label))
            .toEqual(["stateDelivery:notice", "stateDelivery:null", "stateChanged", "terminalResult"]);
          const changed = events.find((e) => e.type === "stateChanged") as Extract<P2PAdapterEvent, { type: "stateChanged" }>;
          expect(changed.snapshot.state).toEqual(hostFinal);
          await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0]?.type).toBe("terminal_result"), TERMINAL_WAIT);
          expect((await gameFrames(conn)).slice(1).map((m) => m.type)).toEqual(["state_update", "terminal_result"]);
        } finally {
          adapter.dispose();
        }
      },
    );

    it("commits when every seat was withheld, giving the guest its final view and then its statement", async () => {
      const { adapter, events, conn, hostSocket, guestSocket } = await startRealNativeGame("withheld-all");
      try {
        const hostFinal = finalView(0);
        const guestFinal = finalView(1);
        const byPid = new Map([[0, delivery(0, hostFinal)], [1, delivery(1, guestFinal)]]);
        serveDeliveries(byPid);
        withheldFrame(hostSocket);
        withheldFrame(guestSocket);
        terminalFrame(guestSocket, byPid.get(1)!);
        terminalFrame(hostSocket, byPid.get(0)!);

        await vi.waitFor(async () => expect((await gameFrames(conn)).slice(-1)[0]?.type).toBe("terminal_result"), TERMINAL_WAIT);
        expect(hostTerminal(adapter)?.revision).toBe(2);
        expect(events.some((e) => e.type === "terminalUnavailable")).toBe(false);
        const frames = await gameFrames(conn);
        expect(frames.slice(1).map((m) => m.type)).toEqual(["state_withheld", "state_update", "terminal_result"]);
        expect(frames[2]).toMatchObject({ revision: 2, state: guestFinal });

        const guestEvents = await settleRealGuest(frames);
        expect(guestEvents.filter((e) => e.type === "stateDelivery" || e.type.startsWith("terminal")).map(label))
          .toEqual(["stateDelivery:notice", "stateDelivery:null", "terminalResult"]);
      } finally {
        adapter.dispose();
      }
    });

    it("reports the terminal unavailable when a withheld guest's final view was stripped", async () => {
      const { adapter, events, conn, hostSocket, guestSocket } = await startRealNativeGame("withheld-stripped-guest");
      try {
        const hostFinal = finalView(0);
        const byPid = new Map([[0, delivery(0, hostFinal)], [1, delivery(1, undefined)]]);
        serveDeliveries(byPid);
        withheldFrame(guestSocket);
        stateFrame(hostSocket, hostFinal);
        terminalFrame(guestSocket, byPid.get(1)!);
        terminalFrame(hostSocket, byPid.get(0)!);

        await vi.waitFor(() => expect(events).toContainEqual({
          type: "terminalUnavailable",
          message: "Full terminal authority is invalid for seat 1",
        }));
        expect(hostTerminal(adapter)).toBeNull();
        await vi.advanceTimersByTimeAsync(2 * 5_000);
        await flushPromises(20);
        expect((await gameFrames(conn)).slice(1)).toEqual([
          expect.objectContaining({ type: "state_withheld", revision: 2 }),
        ]);
      } finally {
        adapter.dispose();
      }
    });

    it("reports the terminal unavailable when a withheld host's final view was stripped", async () => {
      const { adapter, events, hostSocket, guestSocket } = await startRealNativeGame("withheld-stripped-host");
      try {
        const guestFinal = finalView(1);
        const byPid = new Map([[0, delivery(0, undefined)], [1, delivery(1, guestFinal)]]);
        serveDeliveries(byPid);
        withheldFrame(hostSocket);
        stateFrame(guestSocket, guestFinal);
        terminalFrame(guestSocket, byPid.get(1)!);
        terminalFrame(hostSocket, byPid.get(0)!);

        await vi.waitFor(() => expect(events).toContainEqual({
          type: "terminalUnavailable",
          message: "Full terminal authority is invalid for seat 0",
        }));
        expect(events.some((e) => e.type === "stateChanged")).toBe(false);
        expect(hostTerminal(adapter)).toBeNull();
      } finally {
        adapter.dispose();
      }
    });
  });
});

/**
 * #7924, delivery contract: an applied action must reach every guest
 * EVENTUALLY, not just when the immediate fan-out succeeds.
 *
 * The immediate fan-out isolates a failed per-guest viewer read, but that
 * alone still strands the seat: its adapter cache never receives the applied
 * state, and the guest watchdog compares the screen against exactly that
 * cache. Two host-side structures plus the 5s redelivery sweep close the gap:
 * `guestAckedRevisions` (how far along each seat is) and
 * `terminalResultReceipts` (which guests durably committed their statements).
 * `shouldRedeliver` reads both, and BOTH lag checks — the sweep's nomination
 * and `redeliverGuestState`'s own re-check — go through it.
 *
 * `guestAckedRevisions` uses two different signals on purpose, because the two
 * failure directions are not symmetric. It ADVANCES only on the seat's own
 * `state_ack`: a `send` resolving true only means the bytes reached the
 * channel (peerjs parks anything past its buffered-amount budget in a buffer
 * `close()` discards), so a ledger that advanced on transmission marked a seat
 * delivered while the host was still waiting on that seat to act, and the
 * sweep skipped the very seat that deadlocked the match. It is CREATED on an
 * accepted handshake send — `game_setup` or `reconnect_ack`, never
 * `state_update` — because a seat with no entry is one the sweep can never
 * nominate. The asymmetry is one-sided: a false negative disarms the sweep for
 * good, while a false positive is merely no worse than the handshake never
 * having been sent — a parked handshake never authenticates the guest, so the
 * redelivered `state_update`s it would receive are discarded anyway.
 *
 * A consequence worth stating, because it changes what "duplicate frame"
 * means here: a seat nominated ONLY by the terminal clause still runs the full
 * `redeliverGuestState`, so it gets a state frame at its CURRENT revision
 * before the terminal frame. That duplicate is expected and harmless — the
 * guest's stale guard is a strict `<`, so an equal-revision frame passes
 * through, settles `pendingResolve` and produces a fresh ack.
 *
 * Measured, so the claim stays honest. Each probe below was applied to
 * `p2p-adapter.ts` alone and the whole frontend suite re-run; the counts are
 * that run's, not an inference:
 *
 *   P1  no-op `queueLaggingRedeliveries`      → 10 of the 13 tests here red.
 *       The three left green are the two setup tests and the
 *       reconnect-stops-nominating one, all NEGATIVE claims about the sweep.
 *   P2  drop the rethrow after the setup loop → both setup tests red.
 *   P3  drop `shouldRedeliver`'s create-guard → "does not adopt a seat that
 *       never took its game_setup" reds, and only it. That test's seat never
 *       gets a `game_setup` send at all (its viewer read throws), so no
 *       accepted send seeds it and the guard stays the only thing standing
 *       between it and the terminal clause.
 *   P4  leave `redeliverGuestState`'s own re-check on the lag-only inline
 *       form                                  → the two terminal-clause tests
 *       red ("heals a seat whose final projection and terminal handoff reads rejected" and
 *       "re-sends a terminal statement whose bytes never reached the
 *       channel"): the seat is nominated and then returns before sending.
 *   P5  restore TRANSMISSION semantics on the state fan-out (advance the
 *       entry when `send` resolves true)      → 4 red: "resyncs a seat whose
 *       channel took the frame but never applied it", "ignores a guest ack
 *       claiming a revision the host never reached", and both new tests
 *       below, each of which needs a seat that a true send does NOT make
 *       current. This probe IS the shipped bug.
 *   P6  treat reconnect channel acceptance as terminal delivery without a
 *       receipt → the terminal retention assertions fail.
 *   P7  drop `seedGuestEntry` from the setup fan-out → "heals a seat whose
 *       handshake ack never reached the host" reds, and only it: with no
 *       entry the create-guard disarms the sweep, and the seat cannot ack its
 *       way back in because the frame that would let it never arrives.
 *   P8  drop `recordGuestAck`'s `Number.isInteger` gate → "ignores a guest ack
 *       whose revision is not a number" reds, and only it.
 *
 * Every test in this block is red under at least one probe.
 */
describe("P2PHostAdapter — per-guest eventual state delivery", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    // Re-pin the hoisted defaults: earlier tests in this file replace both
    // wholesale via `mockResolvedValue` (a terminal state without
    // `filteredFor`, and a GameOver `getState`), and neither `mockClear` nor
    // `vi.clearAllMocks` restores a replaced implementation. The per-seat
    // `filteredFor` assertions below need the per-viewer default, and a leaked
    // GameOver `getState` would close the game before these tests act.
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => ({
      state: { filteredFor: pid, players: [] },
      actions: [],
      autoPassRecommended: false,
    }));
    (mockGetState as unknown as {
      mockImplementation: (implementation: () => Promise<unknown>) => void;
    }).mockImplementation(async () => ({
      players: [],
      objects: {},
      waiting_for: { type: "Priority", data: { player: 0 } },
    }));
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  /** Reach guard, same shape as `failNextHostSnapshotRead` above:
   * `consumed()` is true only if the scripted rejection actually ran. */
  function failNextViewerSnapshot(): { consumed: () => boolean } {
    let reached = false;
    (mockGetViewerSnapshot as unknown as {
      mockImplementationOnce: (implementation: () => Promise<unknown>) => void;
    }).mockImplementationOnce(async () => {
      reached = true;
      throw new Error("viewer snapshot failed");
    });
    return { consumed: () => reached };
  }

  /** Advance to the next sweep and then WAIT FOR ITS OUTPUT, instead of
   * draining a fixed number of microtask turns.
   *
   * The delivery chain needs more await turns than a fixed five-microtask
   * drain (queue, handoff, viewer read, send queue, encode, decode), and for a
   * closed game the terminal statement additionally crosses a REAL macrotask:
   * the `crypto.subtle.digest` inside `p2pFinalStateCommitment`, which no
   * microtask drain can await. (Not the gzip encode — this file stubs
   * `encodeWireMessage`, see the `vi.mock` at the top.) So a fixed drain after
   * the timer is a race — green on an idle machine, red under CI load, which
   * is how the terminal test below failed on the maintainer's merge head.
   *
   * Measured, not assumed: chaining 50 extra digests into
   * `p2pFinalStateCommitment` reproduces that CI failure verbatim against a
   * fixed drain (`expected … to have a length of 2 but got 1`); the same delay
   * in the viewer-snapshot mock reds the other tests of this block, which are
   * green in CI today but rest on the same fixed drain. With this helper they
   * stay green under either delay and under both at once. */
  async function sweepAndWaitFor(check: () => void | Promise<void>): Promise<void> {
    await vi.advanceTimersByTimeAsync(5_000);
    // `waitFor` polls on REAL timers and gives up after `timeout` of real time,
    // while each poll advances the FAKE clock by `interval`. 2 s of real budget
    // is sized for a loaded CI runner; the fake clock then reaches at most
    // 5 s + 2 s, still short of the next 5 s sweep tick at 10 s, so polling can
    // never fire a second sweep behind the assertion's back.
    await vi.waitFor(check, { interval: 10, timeout: 2_000 });
  }

  function statesSentTo(messages: unknown[]): Array<{ revision?: number; state?: { filteredFor?: number } }> {
    return messages.filter((m) => (m as { type?: string }).type === "state_update") as
      Array<{ revision?: number; state?: { filteredFor?: number } }>;
  }

  it("accepts a guest acknowledgement during a suspended AI loop without redundant sweep sends", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
    await adapter.initializeGame();
    await guest.getSentMessages();
    guest.stopAcking();
    const held = deferred<void>();
    const ai = vi.spyOn(adapter as unknown as { runAiLoop(): Promise<void> }, "runAiLoop")
      .mockImplementationOnce(() => held.promise);
    const action = guest.simulateData({ type: "action", senderPlayerId: 1, action: { type: "PassPriority" } });
    let acknowledgement = Promise.resolve();
    try {
      await vi.waitFor(() => expect(ai).toHaveBeenCalled(), { interval: 10, timeout: 2000 });
      const published = await guest.getSentMessages();
      const publishedCount = published.length;
      const frame = published.find((msg) => (msg as P2PMessage).type === "state_update") as Extract<P2PMessage, { type: "state_update" }>;
      expect(frame.revision).toEqual(expect.any(Number));
      expect(frame.authority).toBeDefined();
      acknowledgement = guest.simulateData({ type: "state_ack", revision: frame.revision, authority: frame.authority });
      await vi.advanceTimersByTimeAsync(15000);
      await (adapter as unknown as { deliveryQueue: Promise<void> }).deliveryQueue;
      expect(statesSentTo((await guest.getSentMessages()).slice(publishedCount))).toHaveLength(0);
    } finally {
      held.resolve(undefined);
      await Promise.all([action, acknowledgement]);
      ai.mockRestore();
      adapter.dispose();
    }
  });

  it("does not claim a state acknowledgement from a channel that has not identified itself", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const hostile = new FakeOpenableConnection();
    emitConnection(hostile as unknown as DataConnection);
    hostile.fireOpen();
    await hostile.simulateData({ type: "state_ack", revision: 1 });
    // An unclaimed acknowledgement keeps ordinary dispatch, so the first-frame
    // contract still rejects it instead of the fast path swallowing it.
    const rejected = (await hostile.getSentMessages()).find((m) => (m as { type?: string }).type === "reconnect_rejected");
    expect(rejected).toEqual(expect.objectContaining({ reasonCode: "first_message_invalid" }));
    await vi.advanceTimersByTimeAsync(0);
    expect(hostile.open).toBe(false);
    adapter.dispose();
  });

  it("rejects a fast-path acknowledgement stamped by a different host incarnation", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
    await adapter.initializeGame();
    await guest.getSentMessages();
    guest.stopAcking();
    await guest.simulateData({ type: "action", senderPlayerId: 1, action: { type: "PassPriority" } });
    const frame = (await guest.getSentMessages()).find((m) => (m as P2PMessage).type === "state_update") as Extract<P2PMessage, { type: "state_update" }>;
    expect(frame.authority).toBeDefined();
    await guest.simulateData({
      type: "state_ack",
      revision: frame.revision,
      authority: { ...frame.authority!, hostIncarnation: `${frame.authority!.hostIncarnation}-other` },
    });
    const rejected = (await guest.getSentMessages()).find((m) => (m as { type?: string }).type === "reconnect_rejected");
    expect(rejected).toEqual(expect.objectContaining({ reason: "Host session superseded" }));
    await vi.advanceTimersByTimeAsync(0);
    expect(guest.open).toBe(false);
    adapter.dispose();
  });

  it.each(["queued", "in flight"] as const)("keeps redelivery single-flight while %s and permits the next retry", async (phase) => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: [], sideboard: [] } } });
    await adapter.initializeGame();
    await guest.getSentMessages();
    guest.stopAcking();
    await guest.simulateData({ type: "action", senderPlayerId: 1, action: { type: "PassPriority" } });
    const before = (await guest.getSentMessages()).length;
    const held = deferred<unknown>();
    const queue = adapter as unknown as {
      deliveryQueue: Promise<void>;
      enqueueDelivery(operation: () => Promise<unknown>): Promise<unknown>;
    };
    if (phase === "queued") {
      void queue.enqueueDelivery(() => held.promise);
    } else {
      (mockGetViewerSnapshot as unknown as { mockImplementationOnce(fn: () => Promise<unknown>): void })
        .mockImplementationOnce(() => held.promise);
    }
    try {
      await vi.advanceTimersByTimeAsync(15000);
      const drained = queue.deliveryQueue;
      held.resolve({ state: { filteredFor: 1, players: [] }, actions: [], autoPassRecommended: false });
      await drained;
      expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(5000);
      await queue.deliveryQueue;
      expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(2);
    } finally {
      held.resolve({ state: { filteredFor: 1, players: [] }, actions: [], autoPassRecommended: false });
      await queue.deliveryQueue;
      adapter.dispose();
    }
  });

  it("redelivers the applied action's state after the guest's viewer read rejected", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    mockSubmitAction.mockClear();
    const before = (await guest.getSentMessages()).length;
    const injection = failNextViewerSnapshot();

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    // The scripted failure ran, the engine applied the action,
    expect(injection.consumed()).toBe(true);
    expect(mockSubmitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 1);
    // and the immediate fan-out could not serve this seat — no state frame,
    // but no failure report either (the action HAS applied).
    const immediate = (await guest.getSentMessages()).slice(before);
    expect(statesSentTo(immediate)).toHaveLength(0);
    expect(immediate.some((m) => {
      const type = (m as { type?: string }).type;
      return type === "action_rejected" || type === "action_failed";
    })).toBe(false);

    // One sweep later the seat holds its own filtered authoritative state.
    await sweepAndWaitFor(async () => {
      expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(1);
    });
    const redelivered = statesSentTo((await guest.getSentMessages()).slice(before));
    expect(redelivered[0].state?.filteredFor).toBe(1);

    // The fake ACKED the redelivery, which is what advances the seat's entry
    // to the authoritative revision: further sweeps stay quiet. (The send
    // resolving true would not have been enough — this assertion depends on
    // the harness's auto-ack, not on the redelivery alone.)
    await vi.advanceTimersByTimeAsync(5_000);
    // A negative ("nothing more went out") cannot be polled for, so cross the
    // real event loop the way this file already does elsewhere.
    await vi.advanceTimersByTimeAsync(0);
    expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(1);
    adapter.dispose();
  });

  it("redelivers the applied interaction's state after the guest's viewer read rejected", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    mockSubmitInteraction.mockClear();
    const before = (await guest.getSentMessages()).length;
    const injection = failNextViewerSnapshot();

    await guest.simulateData({
      type: "interaction",
      senderPlayerId: 1,
      submission: {},
    });
    await flushPromises();

    expect(injection.consumed()).toBe(true);
    expect(mockSubmitInteraction).toHaveBeenCalled();
    const immediate = (await guest.getSentMessages()).slice(before);
    expect(statesSentTo(immediate)).toHaveLength(0);
    expect(immediate.some((m) => {
      const type = (m as { type?: string }).type;
      return type === "action_rejected" || type === "action_failed";
    })).toBe(false);

    await sweepAndWaitFor(async () => {
      expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(1);
    });
    const redelivered = statesSentTo((await guest.getSentMessages()).slice(before));
    expect(redelivered[0].state?.filteredFor).toBe(1);
    adapter.dispose();
  });

  // The isolation half of the contract: seat 1's failed viewer read must not
  // abort seat 2's IMMEDIATE delivery (the pre-fix fan-out awaited the reads
  // serially, so one rejection starved every later seat). Seat 2's single
  // frame also pins that a broadcast the seat ACKS leaves it current — without
  // that, the sweep would resend to a seat that missed nothing.
  it("serves the healthy seat immediately while the failed seat waits for the sweep", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const guestOne = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const guestTwo = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    const beforeOne = (await guestOne.getSentMessages()).length;
    const beforeTwo = (await guestTwo.getSentMessages()).length;
    // Seat 1 joined first, so the fan-out reads its view first.
    const injection = failNextViewerSnapshot();

    await guestOne.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    expect(injection.consumed()).toBe(true);
    const immediateTwo = statesSentTo((await guestTwo.getSentMessages()).slice(beforeTwo));
    expect(immediateTwo).toHaveLength(1);
    expect(immediateTwo[0].state?.filteredFor).toBe(2);
    expect(statesSentTo((await guestOne.getSentMessages()).slice(beforeOne))).toHaveLength(0);

    // The sweep heals seat 1 and leaves the already-served seat 2 alone.
    await sweepAndWaitFor(async () => {
      expect(statesSentTo((await guestOne.getSentMessages()).slice(beforeOne))).toHaveLength(1);
    });
    const healedOne = statesSentTo((await guestOne.getSentMessages()).slice(beforeOne));
    expect(healedOne[0].state?.filteredFor).toBe(1);
    await vi.advanceTimersByTimeAsync(0);
    expect(statesSentTo((await guestTwo.getSentMessages()).slice(beforeTwo))).toHaveLength(1);
    adapter.dispose();
  });

  // The same isolation for the SETUP fan-out, which the sweep cannot repair.
  // Unisolated, one rejected read starved every LATER seat of its `game_setup`
  // — permanently: with no `game_setup` send there is nothing to seed the
  // seat's entry, so the sweep skips it by design, and a second start returns
  // early because `gameStarted` is already true.
  //
  // The isolation buys those later seats their frame. It must NOT also buy
  // silence: the seat whose own read failed waits on a promise that never
  // settles (the guest resolves `initializeGame` only on
  // `game_setup`/`reconnect_ack`), so the host stays the only party that can
  // learn of it — hence the rethrow after the loop. This pins both halves.
  it("still sends game_setup to the later seat, and still fails loudly", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const guestOne = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const guestTwo = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    // Seat 1 joined first, so the setup fan-out reads its view first.
    const injection = failNextViewerSnapshot();

    await expect(adapter.initializeGame()).rejects.toThrow("viewer snapshot failed");
    await flushPromises();

    expect(injection.consumed()).toBe(true);
    const setupsFor = async (guest: typeof guestOne): Promise<unknown[]> =>
      (await guest.getSentMessages()).filter((m) => (m as { type?: string }).type === "game_setup");
    expect(await setupsFor(guestTwo)).toHaveLength(1);
    expect(await setupsFor(guestOne)).toHaveLength(0);

    // The starved seat stays with the setup/reconnect path on purpose: with no
    // `game_setup` send there is no accepted handshake to seed its entry, and
    // a `state_update` cannot stand in for the handshake — a guest discards
    // state frames it cannot authenticate. So the sweep must NOT adopt it.
    await vi.advanceTimersByTimeAsync(5_000);
    await vi.advanceTimersByTimeAsync(0);
    expect(statesSentTo(await guestOne.getSentMessages())).toHaveLength(0);
    adapter.dispose();
  });

  // The create-guard: `shouldRedeliver` returns false for a seat with no
  // `guestAckedRevisions` entry. Such a seat was never handed a handshake
  // frame its channel accepted — here its viewer read throws, so no
  // `game_setup` is ever sent and `seedGuestEntry` never runs — and the
  // contract leaves it to the setup/reconnect path, because a `state_update`
  // cannot stand in for the handshake (the guest discards state frames it
  // cannot authenticate).
  //
  // The guard now gates BOTH clauses, and the terminal one is why it must be
  // explicit: `undefined < N` is already false, so the lag clause was
  // accidentally safe, but `terminalResult !== null && !terminalResultReceipts.has(pid)`
  // is TRUE for exactly this seat once the game closes — the close ran, and
  // this seat's terminal send never did. Dropping `acked === undefined` from
  // `shouldRedeliver` is this test's probe.
  it("does not adopt a seat that never took its game_setup", async () => {
    const { adapter, emitConnection } = makeHost(3, 5_000);
    await adapter.initialize();
    const guestOne = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const guestTwo = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    // Seat 1's setup frame is never sent, so nothing seeds its entry. The host
    // is told (see the test above); here only that consequence matters.
    const setupInjection = failNextViewerSnapshot();
    await expect(adapter.initializeGame()).rejects.toThrow("viewer snapshot failed");
    await flushPromises();
    expect(setupInjection.consumed()).toBe(true);

    const gameOverView = (pid: number) => ({
      state: { filteredFor: pid, players: [], waiting_for: { type: "GameOver", data: { winner: 0 } } },
      actions: [],
      autoPassRecommended: false,
    });
    (mockGetState as unknown as { mockResolvedValue: (v: unknown) => void }).mockResolvedValue({
      players: [],
      objects: {},
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    });
    // Seat 1's viewer stays broken for the closing broadcast's two reads (the
    // state fan-out and the terminal close) and is healthy again afterwards.
    // That last part is what makes this discriminate: with an entry the sweep
    // WOULD get a snapshot and send. Without one it never asks.
    let failuresLeft = 2;
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (impl: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => {
      if (pid === 1 && failuresLeft > 0) {
        failuresLeft -= 1;
        throw new Error("seat 1 viewer read failed");
      }
      return gameOverView(pid);
    });

    await guestTwo.simulateData({
      type: "action",
      senderPlayerId: 2,
      action: { type: "PassPriority" },
    });
    await flushPromises();
    expect(failuresLeft).toBe(0);

    await vi.advanceTimersByTimeAsync(5_000);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(5_000);
    await vi.advanceTimersByTimeAsync(0);
    // Never adopted, across two sweeps, although its viewer would answer now.
    expect(statesSentTo(await guestOne.getSentMessages())).toHaveLength(0);
    adapter.dispose();
  });

  // The game-ending broadcast is the one delivery a seat cannot afford to
  // miss twice: the terminal fan-out is one-shot, and the guest refuses a
  // `terminal_result` whose revision it never received. The sweep therefore
  // re-commits the terminal statement AFTER the healing state frame. The two
  // frames settle independently: the seat's ack clears the lag clause, and
  // only a durable guest receipt clears the terminal redelivery obligation.
  it("re-commits the terminal result for the seat that missed the game-ending broadcast", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    const before = (await guest.getSentMessages()).length;
    const gameOver = {
      players: [],
      objects: {},
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    };
    // Both host snapshot reads (publish + terminal close) see the final
    // board, and so does every viewer read after the scripted rejection.
    (mockGetState as unknown as { mockResolvedValue: (v: unknown) => void }).mockResolvedValue(gameOver);
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => ({
      state: { filteredFor: pid, players: [], waiting_for: { type: "GameOver", data: { winner: 0 } } },
      actions: [],
      autoPassRecommended: false,
    }));
    const injection = failNextViewerSnapshot();

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    expect(injection.consumed()).toBe(true);
    // The one-shot terminal fan already fired, at a revision this seat never
    // cached — unusable for that guest — and no state frame went out.
    const immediate = (await guest.getSentMessages()).slice(before);
    expect(immediate.filter((m) => (m as { type?: string }).type === "terminal_result")).toHaveLength(1);
    expect(statesSentTo(immediate)).toHaveLength(0);

    await sweepAndWaitFor(async () => {
      const sent = (await guest.getSentMessages()).slice(before);
      expect(sent.filter((m) => (m as { type?: string }).type === "terminal_result")).toHaveLength(2);
    });
    const afterSweep = (await guest.getSentMessages()).slice(before);
    const states = statesSentTo(afterSweep);
    expect(states).toHaveLength(1);
    const terminals = afterSweep.filter((m) => (m as { type?: string }).type === "terminal_result") as
      Array<{ result?: { recipient?: number; revision?: number; finalStateCommitment?: string } }>;
    expect(terminals).toHaveLength(2);
    expect(terminals[1].result?.recipient).toBe(1);
    expect(terminals[1].result?.revision).toBe(states[0].revision);
    // The binding that decides acceptance on the guest: the fresh statement
    // must commit to exactly the state the healing frame delivered.
    expect(terminals[1].result?.finalStateCommitment).toBe(
      await p2pFinalStateCommitment(states[0].state as unknown as GameState),
    );
    // The healing state frame precedes the fresh terminal statement (FIFO).
    expect(afterSweep.indexOf(states[0] as never)).toBeLessThan(afterSweep.indexOf(terminals[1] as never));
    adapter.dispose();
  });

  // A seat with no final publication still needs a terminal handoff read.
  // Failed projection AND handoff reads must neither abort the host's close nor
  // prevent the sweep from delivering a bound final board and terminal later.
  it("heals a seat whose final projection and terminal handoff reads rejected, and still closes the host", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    const before = (await guest.getSentMessages()).length;
    (mockGetState as unknown as { mockResolvedValue: (v: unknown) => void }).mockResolvedValue({
      players: [],
      objects: {},
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    });
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => ({
      state: { filteredFor: pid, players: [], waiting_for: { type: "GameOver", data: { winner: 0 } } },
      actions: [],
      autoPassRecommended: false,
    }));
    const projectionFailure = failNextViewerSnapshot();
    const handoffFailure = failNextViewerSnapshot();

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    expect(projectionFailure.consumed()).toBe(true);
    expect(handoffFailure.consumed()).toBe(true);
    expect(events.filter((event) => event.type === "terminalResult")).toHaveLength(1);
    // Neither final read succeeded, so the seat still needs both payloads.
    const immediate = (await guest.getSentMessages()).slice(before);
    expect(statesSentTo(immediate)).toHaveLength(0);
    expect(immediate.filter((m) => (m as { type?: string }).type === "terminal_result")).toHaveLength(0);

    await sweepAndWaitFor(async () => {
      const sent = (await guest.getSentMessages()).slice(before);
      expect(sent.filter((m) => (m as { type?: string }).type === "terminal_result")).toHaveLength(1);
    });
    const afterSweep = (await guest.getSentMessages()).slice(before);
    const states = statesSentTo(afterSweep);
    const healing = states[states.length - 1];
    const terminals = afterSweep.filter((m) => (m as { type?: string }).type === "terminal_result") as
      Array<{ result?: { recipient?: number; revision?: number; finalStateCommitment?: string } }>;
    expect(terminals[0].result?.recipient).toBe(1);
    expect(terminals[0].result?.revision).toBe(healing.revision);
    // Same binding the guest checks: the statement commits to exactly the state
    // the healing frame delivered.
    expect(terminals[0].result?.finalStateCommitment).toBe(
      await p2pFinalStateCommitment(healing.state as unknown as GameState),
    );
    expect(afterSweep.indexOf(healing as never)).toBeLessThan(afterSweep.indexOf(terminals[0] as never));
    adapter.dispose();
  });

  /** Keepalive `ping`s ride the same channel and land in `sent` whenever the
   * fake clock crosses 5 s. They are transport, not delivery, so an
   * exact-zero assertion about what a seat received must exclude them. */
  function deliveryFramesIn(messages: unknown[]): unknown[] {
    return messages.filter((m) => {
      const type = (m as { type?: string }).type;
      return type !== "ping" && type !== "pong" && type !== "player_latencies";
    });
  }

  // THE BUG. `send` resolving true only means the bytes reached the channel;
  // peerjs parks anything past its buffered-amount budget in a buffer that
  // `close()` discards. A ledger recording transmission therefore called this
  // seat current while the host was still waiting on it to act — the sweep
  // skipped it, the host could not advance its revision, and the match
  // deadlocked. Acceptance semantics make the sweep the way out.
  //
  // `stopAcking()` models exactly that seat: every send succeeds, nothing is
  // ever applied.
  it("resyncs a seat whose channel took the frame but never applied it", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    // The setup frame WAS applied, so the seat has an entry and the
    // create-guard is not what this test measures.
    expect(guest.acksSent).not.toHaveLength(0);
    guest.stopAcking();
    const before = (await guest.getSentMessages()).length;

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    // Non-vacuity: the fan-out succeeded. Every viewer read resolved and the
    // channel took the bytes — a transmission ledger would record this seat as
    // current here, and never send it anything again.
    expect(mockSubmitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 1);
    expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(1);

    // Acceptance semantics: no ack, so the seat is still behind and the sweep
    // resends the current authoritative state.
    await sweepAndWaitFor(async () => {
      expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(2);
    });
    const resent = statesSentTo((await guest.getSentMessages()).slice(before));
    expect(resent[1].state?.filteredFor).toBe(1);
    adapter.dispose();
  });

  // `revision` crosses the trust boundary: `validateMessage` checks type
  // membership only, and nothing on the decode path validates a field. An
  // unclamped `1e9` makes the lag clause false forever, which strands the seat
  // permanently — this bug's own symptom, reachable from one frame.
  it("ignores a guest ack claiming a revision the host never reached", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    guest.stopAcking();
    await guest.simulateData({ type: "state_ack", revision: 1e9 });
    const before = (await guest.getSentMessages()).length;

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();
    expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(1);

    // Clamped to the host's own revision, so the seat is still behind.
    await sweepAndWaitFor(async () => {
      expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(2);
    });
    adapter.dispose();
  });

  // Terminal delivery gets its own bit rather than a revision, and this is
  // why. Here the seat is FULLY current on state — its ack equals the
  // authoritative revision — and must still be nominated, because its
  // `terminal_result` never reached the channel. No revision ledger can
  // express that, which is what the old ledger's `revision - 1` back-dating was
  // simulating; and once the redelivered state frame is acked (the late ack),
  // the simulation would be undone before the terminal frame ever went out.
  it("re-sends a terminal statement whose bytes never reached the channel", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    const before = (await guest.getSentMessages()).length;
    (mockGetState as unknown as { mockResolvedValue: (v: unknown) => void }).mockResolvedValue({
      players: [],
      objects: {},
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    });
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => ({
      state: { filteredFor: pid, players: [], waiting_for: { type: "GameOver", data: { winner: 0 } } },
      actions: [],
      autoPassRecommended: false,
    }));
    // The closing broadcast's state frame lands and is acked; the terminal
    // frame that follows it finds a channel that cannot take bytes.
    guest.refuseSendsAfter("state_update");

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();

    const immediate = (await guest.getSentMessages()).slice(before);
    expect(statesSentTo(immediate)).toHaveLength(1);
    expect(immediate.filter((m) => (m as { type?: string }).type === "terminal_result")).toHaveLength(0);
    // The seat is provably current on state, so ONLY the terminal clause can
    // nominate it below.
    expect(guest.acksSent[guest.acksSent.length - 1])
      .toMatchObject({ revision: statesSentTo(immediate)[0].revision });

    guest.reopen();
    await sweepAndWaitFor(async () => {
      const sent = (await guest.getSentMessages()).slice(before);
      expect(sent.filter((m) => (m as { type?: string }).type === "terminal_result")).toHaveLength(1);
    });
    const afterSweep = (await guest.getSentMessages()).slice(before);
    const states = statesSentTo(afterSweep);
    const terminals = afterSweep.filter((m) => (m as { type?: string }).type === "terminal_result") as
      Array<{ result?: { recipient?: number; revision?: number } }>;
    expect(states).toHaveLength(2);
    expect(terminals[0].result?.recipient).toBe(1);
    expect(terminals[0].result?.revision).toBe(states[1].revision);
    expect(afterSweep.indexOf(states[1] as never)).toBeLessThan(afterSweep.indexOf(terminals[0] as never));
    expect(guest.terminalReceiptsSent).toHaveLength(1);

    // And the flag terminates it: the delivered statement stops the sweep,
    // even though `terminalResult` stays armed for the rest of the session.
    await vi.advanceTimersByTimeAsync(5_000);
    await vi.advanceTimersByTimeAsync(0);
    expect(deliveryFramesIn((await guest.getSentMessages()).slice(before)))
      .toHaveLength(deliveryFramesIn(afterSweep).length);
    adapter.dispose();
  });

  // `terminalResult` is never cleared for an adapter incarnation, so the
  // terminal clause stays armed forever after a close. A seat that takes its
  // statement on the reconnect path must therefore be recorded there too —
  // otherwise it is nominated every 5 s for the life of the session, each tick
  // costing a `reconnectHandoff` viewer-snapshot round trip plus a duplicate
  // pair of frames.
  //
  // The FIRST tick is the measurement. Two ticks would not discriminate: the
  // redelivery's own terminal write self-terminates the loop after one tick,
  // so a missing reconnect-path write shows up as one duplicate pair and then
  // silence.
  it("stops nominating a seat that took its terminal result on reconnect", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    const setup = (await guest.getSentMessages()).find(
      (m): m is { type: "game_setup"; playerToken: string } =>
        (m as { type?: string }).type === "game_setup",
    );
    const token = setup!.playerToken;

    (mockGetState as unknown as { mockResolvedValue: (v: unknown) => void }).mockResolvedValue({
      players: [],
      objects: {},
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    });
    (mockGetViewerSnapshot as unknown as {
      mockImplementation: (implementation: (pid: number) => Promise<unknown>) => void;
    }).mockImplementation(async (pid: number) => ({
      state: { filteredFor: pid, players: [], waiting_for: { type: "GameOver", data: { winner: 0 } } },
      actions: [],
      autoPassRecommended: false,
    }));
    // The one-shot terminal fan-out cannot reach this seat, so the reconnect
    // path is the ONLY place it can be recorded as having taken its statement.
    // (Disconnecting the seat BEFORE the close is not an option: a
    // disconnected seat pauses the host and `submitAction` refuses.)
    guest.refuseSendsAfter("state_update");
    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();
    const closed = await guest.getSentMessages();
    expect(closed.filter((m) => (m as { type?: string }).type === "terminal_result")).toHaveLength(0);

    // Now the seat drops and comes back. The game is already terminal, so the
    // seat is held without a grace timer.
    guest.simulateClose();
    const rejoin = await joinGuest(emitConnection, { type: "reconnect", playerToken: token });
    // `handleFirstContact` fires the reconnect completion and forgets it, and
    // the statement it commits crosses a real `crypto.subtle.digest`, so no
    // microtask drain can await it. Poll, the way `sweepAndWaitFor` does — and
    // well short of the 5 s sweep tick this test then fires deliberately.
    await vi.waitFor(async () => {
      const sent = await rejoin.getSentMessages();
      expect(sent.filter((m) => (m as { type?: string }).type === "terminal_result")).toHaveLength(1);
    }, { interval: 10, timeout: 2_000 });
    expect(rejoin.terminalReceiptsSent).toHaveLength(1);
    const handshake = await rejoin.getSentMessages();
    expect(handshake.filter((m) => (m as { type?: string }).type === "reconnect_ack")).toHaveLength(1);
    // The seat is current on state because it acked the CLOSING `state_update`
    // before it dropped, so its entry already equals `handoff.revision`. (Not
    // because the reconnect ack was recorded: the host's real message handler
    // is installed only after the `reconnect_ack` send, the seed, and the
    // terminal send, and `peer.ts` buffers nothing while the drain handler is
    // attached — so that ack races, and this test does not depend on it.)
    // The lag clause is therefore provably false before the tick — exact zero
    // assertion, not "no growth".
    const before = handshake.length;

    await vi.advanceTimersByTimeAsync(5_000);
    await vi.advanceTimersByTimeAsync(0);
    expect(deliveryFramesIn((await rejoin.getSentMessages()).slice(before))).toHaveLength(0);
    adapter.dispose();
  });

  // Why the ENTRY is created on transmission even though it ADVANCES on
  // acceptance. The guest's ack is fire-and-forget — `P2PGuestAdapter.send`
  // returns `void` and discards `trySend`'s boolean — so a handshake ack can
  // be lost with nothing anywhere retrying it. Were the ack also the create,
  // that single loss would disarm the sweep permanently: the host holds no
  // entry, `shouldRedeliver` returns false at the create-guard, and the seat
  // cannot produce another ack because every remaining ack site needs a frame
  // the sweep will now never send. That is the reported deadlock verbatim — a
  // guest stuck on "Waiting for another player to decide their opening hand"
  // while the host waits on that same seat.
  //
  // `seedGuestEntry` closes it: the accepted `game_setup` send creates the
  // entry at revision 1, so one revision later the lag clause is true and the
  // sweep serves the seat the frame it needs to rejoin the conversation.
  it("heals a seat whose handshake ack never reached the host", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    // Every ack from this seat is lost, the handshake's included.
    guest.stopAcking();
    await adapter.initializeGame();
    await flushPromises();

    // Non-vacuity, and the line that separates this from the create-guard
    // test: that seat's viewer read throws so no `game_setup` is ever sent,
    // while this one WAS handed its frame and the channel took it.
    const setups = (await guest.getSentMessages()).filter(
      (m) => (m as { type?: string }).type === "game_setup",
    );
    expect(setups).toHaveLength(1);
    expect(guest.acksSent).toHaveLength(0);

    const before = (await guest.getSentMessages()).length;
    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();
    expect(mockSubmitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 1);
    expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(1);

    // Acks work again, but nothing on the guest side can restart the exchange:
    // the host publishes no new revision while it waits on this seat, so the
    // sweep is the only way out.
    guest.resumeAcking();
    await sweepAndWaitFor(async () => {
      expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(2);
    });
    const resent = statesSentTo((await guest.getSentMessages()).slice(before));
    expect(resent[1].state?.filteredFor).toBe(1);

    // Healed, not merely retried: the resend was acked, so the next sweep is
    // quiet rather than resending forever.
    await vi.advanceTimersByTimeAsync(5_000);
    await vi.advanceTimersByTimeAsync(0);
    expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(2);
    adapter.dispose();
  });

  // `Number.isInteger`, which the `1e9` test above cannot reach: `1e9` IS an
  // integer, so that test probes only the clamp. `Math.min` applies ToNumber,
  // so a non-numeric revision yields `NaN`, and a stored `NaN` is the mirror
  // image of an unclamped `1e9` — neither `undefined` (the create-guard lets
  // it through) nor `< authoritativeRevision` (the lag clause is false
  // forever). It is also self-sealing: `capped > NaN` is false for every
  // later honest ack, and `seedGuestEntry` sees an entry already present, so
  // nothing can ever overwrite it.
  //
  // Sent BEFORE the handshake on purpose. That is when the seat has no entry,
  // which is the one branch that would store the `NaN`.
  it("ignores a guest ack whose revision is not a number", async () => {
    const { adapter, emitConnection } = makeHost(2, 5_000);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    // `validateMessage` validates identity fields but not `revision`, so this
    // malformed revision arrives verbatim.
    await guest.simulateData({ type: "state_ack", revision: "not-a-number" });

    await adapter.initializeGame();
    await flushPromises();
    guest.stopAcking();
    const before = (await guest.getSentMessages()).length;

    await guest.simulateData({
      type: "action",
      senderPlayerId: 1,
      action: { type: "PassPriority" },
    });
    await flushPromises();
    expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(1);

    // Unpoisoned: the seat still reads as behind, so the sweep serves it.
    await sweepAndWaitFor(async () => {
      expect(statesSentTo((await guest.getSentMessages()).slice(before))).toHaveLength(2);
    });
    adapter.dispose();
  });
});

/**
 * Rows 6, 7 (P2P half), 8 (guest leg) and 12 (guest leg).
 *
 * Wire-format note, disclosed: this file stubs `encodeWireMessage` /
 * `decodeWireMessage` (see the `vi.mock` at the top), but the stub's decode
 * ends in the REAL `validateMessage`, so an unknown tag still throws and the
 * real `peer.ts` catch still runs. The real gzip wire format is exercised by
 * `client/src/network/__tests__/protocol.test.ts`.
 */
describe("P2P interaction preview", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  /**
   * An allocation whose segments are UNEQUAL and whose `choiceId` order is NOT
   * the candidate publication order, so a sort or a canonicalisation anywhere
   * on the P2P path is caught rather than coinciding with the input.
   */
  const request = (requestId: string) => ({
    requestId,
    interactionId: "interaction-1",
    response: {
      type: "shortcut",
      data: {
        decision: { type: "fixed", data: { iterations: 6 } },
        pins: [{
          group: 0,
          choiceIds: ["choice-c", "choice-a", "choice-b"],
          amounts: [
            { choiceId: "choice-c", amount: 3 },
            { choiceId: "choice-a", amount: 1 },
            { choiceId: "choice-b", amount: 2 },
          ],
        }],
      },
    },
  });

  const previewAnswer = (requestId: string) => ({
    requestId,
    interactionId: "interaction-1",
    status: { type: "confirmable" },
    progress: { selected: 3, minimum: 1, maximum: 3, aggregate: 6, confirmable: true },
    outcome: "advanced",
    summaries: ["confirmAvailable", "progress"],
  });

  async function authenticatedGuest(conn: FakeDataConnection) {
    const { peer } = createFakePeer();
    const adapter = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    await adapter.initialize();
    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: remoteState("live"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    return adapter;
  }

  // Row 8, guest leg: the guest sends the authored request VERBATIM.
  it("sends the guest's authored request verbatim", async () => {
    const conn = new FakeDataConnection();
    const adapter = await authenticatedGuest(conn);

    const pending = adapter.previewInteraction(request("req-1") as never, 1);
    await flushPromises();

    const sent = (await conn.getSentMessages()).find(
      (message) => (message as { type?: string }).type === "preview_interaction",
    ) as { type: string; request: ReturnType<typeof request> } | undefined;
    expect(sent).toBeDefined();
    expect(sent!.request).toEqual(request("req-1"));
    const pin = sent!.request.response.data.pins[0];
    // Reach guard: the asserted allocation has more than one segment.
    expect(pin.amounts.length).toBeGreaterThan(1);
    expect(pin.amounts.map((a) => a.choiceId)).toEqual(pin.choiceIds);

    await conn.simulateData({
      type: "interaction_preview",
      requestId: "req-1",
      answer: { type: "preview", preview: previewAnswer("req-1") },
    });
    await expect(pending).resolves.toMatchObject({ requestId: "req-1" });
  });

  // Row 6: two in flight, answered OUT OF ORDER; each promise gets its own
  // answer, and an id that was never sent settles nothing.
  it("correlates out-of-order answers and drops an id it never sent", async () => {
    const conn = new FakeDataConnection();
    const adapter = await authenticatedGuest(conn);

    const first = adapter.previewInteraction(request("req-1") as never, 1);
    const second = adapter.previewInteraction(request("req-2") as never, 1);
    const settledFirst = vi.fn();
    const settledSecond = vi.fn();
    void first.then(settledFirst, settledFirst);
    void second.then(settledSecond, settledSecond);
    await flushPromises();

    await conn.simulateData({
      type: "interaction_preview",
      requestId: "req-never-sent",
      answer: { type: "preview", preview: previewAnswer("req-never-sent") },
    });
    await flushPromises();
    expect(settledFirst).not.toHaveBeenCalled();
    expect(settledSecond).not.toHaveBeenCalled();

    await conn.simulateData({
      type: "interaction_preview",
      requestId: "req-2",
      answer: { type: "preview", preview: previewAnswer("req-2") },
    });
    await expect(second).resolves.toMatchObject({ requestId: "req-2" });
    await flushPromises();
    expect(settledFirst).not.toHaveBeenCalled();

    await conn.simulateData({
      type: "interaction_preview",
      requestId: "req-1",
      answer: { type: "preview", preview: previewAnswer("req-1") },
    });
    await expect(first).resolves.toMatchObject({ requestId: "req-1" });
  });

  it("rejects a correlated host failure without disturbing the other entry", async () => {
    const conn = new FakeDataConnection();
    const adapter = await authenticatedGuest(conn);

    const failing = adapter.previewInteraction(request("req-1") as never, 1);
    const surviving = adapter.previewInteraction(request("req-2") as never, 1);
    const settledSurviving = vi.fn();
    void surviving.then(settledSurviving, settledSurviving);
    await flushPromises();

    await conn.simulateData({
      type: "interaction_preview",
      requestId: "req-1",
      answer: { type: "failed", message: "Game paused-manual" },
    });
    await expect(failing).rejects.toMatchObject({
      code: "P2P_ERROR",
      message: "Game paused-manual",
    });
    await flushPromises();
    expect(settledSurviving).not.toHaveBeenCalled();

    await conn.simulateData({
      type: "interaction_preview",
      requestId: "req-2",
      answer: { type: "preview", preview: previewAnswer("req-2") },
    });
    await expect(surviving).resolves.toMatchObject({ requestId: "req-2" });
  });

  // Row 12, guest leg: two in flight, one answered on a live channel, then the
  // channel closes. Delete the `handleHostDisconnect` clearing call and the
  // unanswered promise never settles.
  it("rejects every unanswered preview when the host channel goes away", async () => {
    const conn = new FakeDataConnection();
    const adapter = await authenticatedGuest(conn);

    const answered = adapter.previewInteraction(request("req-1") as never, 1);
    const unanswered = adapter.previewInteraction(request("req-2") as never, 1);
    await flushPromises();

    await conn.simulateData({
      type: "interaction_preview",
      requestId: "req-1",
      answer: { type: "preview", preview: previewAnswer("req-1") },
    });
    await expect(answered).resolves.toMatchObject({ requestId: "req-1" });

    conn.simulateClose();
    // The clearing loop walks the map rather than rejecting indiscriminately.
    await expect(answered).resolves.toMatchObject({ requestId: "req-1" });
    await expect(unanswered).rejects.toMatchObject({
      code: "P2P_ERROR",
      message: "Host disconnected during interaction preview",
    });
    adapter.dispose();
  });

  // Row 7, P2P half, DRIVEN: an undecodable frame is dropped and the session
  // survives it. The control that distinguishes "dropped" from "died" is that
  // a SUBSEQUENT known frame on the same connection is still delivered.
  it("survives an undecodable frame and still delivers the next known one", async () => {
    const conn = new FakeDataConnection();
    const adapter = await authenticatedGuest(conn);

    const pending = adapter.previewInteraction(request("req-1") as never, 1);
    await flushPromises();

    await conn.simulateData({
      type: "interaction_preview_from_the_future",
      requestId: "req-1",
      answer: { type: "preview", preview: previewAnswer("req-1") },
    } as never);
    await flushPromises();

    await conn.simulateData({
      type: "interaction_preview",
      requestId: "req-1",
      answer: { type: "preview", preview: previewAnswer("req-1") },
    });
    await expect(pending).resolves.toMatchObject({ requestId: "req-1" });
    expect(conn.open).toBe(true);
    adapter.dispose();
  });

  // Row 6, host half: the host answers the ASKING guest and no other peer.
  it("answers only the asking guest", async () => {
    const { adapter, emitConnection } = makeHost(3);
    await adapter.initialize();
    const asker = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    const bystander = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();
    mocks.previewInteraction.mockClear();

    await asker.simulateData({ type: "preview_interaction", request: request("req-1") as never });
    await flushPromises();

    // The seat the preview was EVALUATED as, not merely the channel it was
    // answered on: a preview bound to another seat reads that seat's hidden
    // zones. Each seat is read off its own `game_setup` rather than assumed.
    const assignedSeat = async (conn: FakeOpenableConnection) =>
      (
        (await conn.getSentMessages()).find(
          (message) => (message as { type?: string }).type === "game_setup",
        ) as { assignedPlayerId: number }
      ).assignedPlayerId;
    const askerSeat = await assignedSeat(asker);
    expect(askerSeat).not.toBe(await assignedSeat(bystander));
    expect(mocks.previewInteraction).toHaveBeenCalledOnce();
    expect(mocks.previewInteraction).toHaveBeenCalledWith(request("req-1"), askerSeat);

    const answers = (await asker.getSentMessages()).filter(
      (message) => (message as { type?: string }).type === "interaction_preview",
    ) as { requestId: string; answer: { type: string; preview?: { requestId: string } } }[];
    expect(answers).toHaveLength(1);
    expect(answers[0].requestId).toBe("req-1");
    expect(answers[0].answer.type).toBe("preview");
    expect(answers[0].answer.preview!.requestId).toBe("req-1");

    // The negative — and its live-instrument control in the same assertion:
    // the bystander's channel DID carry other host traffic, so an empty
    // preview-frame filter is a measured absence, not a dead capture.
    const bystanderMessages = await bystander.getSentMessages();
    expect(bystanderMessages.length).toBeGreaterThan(0);
    expect(bystanderMessages.filter(
      (message) => (message as { type?: string }).type === "interaction_preview",
    )).toHaveLength(0);
    adapter.dispose();
  });

  // Row 6, host refusals: each is a CORRELATED `failed` frame, never silence.
  // The positive is the same request on a live, running seat, above.
  it("answers a correlated failure for an eliminated seat and a non-running game", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();

    const host = adapter as unknown as {
      eliminatedSeats: Set<number>;
      gameRunState: string;
    };

    host.gameRunState = "paused-manual";
    await guest.simulateData({ type: "preview_interaction", request: request("paused") as never });
    await flushPromises();
    host.gameRunState = "running";

    host.eliminatedSeats.add(1);
    await guest.simulateData({ type: "preview_interaction", request: request("gone") as never });
    await flushPromises();
    host.eliminatedSeats.delete(1);

    const answers = (await guest.getSentMessages()).filter(
      (message) => (message as { type?: string }).type === "interaction_preview",
    ) as { requestId: string; answer: { type: string; message?: string } }[];
    expect(answers.map((a) => [a.requestId, a.answer.type, a.answer.message])).toEqual([
      ["paused", "failed", "Game paused-manual"],
      ["gone", "failed", "Player has conceded and can no longer act"],
    ]);

    // Reach guard: the identical request on a live, running seat IS answered
    // with a preview, so the refusals above are the guards and not a host that
    // fails every preview.
    await guest.simulateData({ type: "preview_interaction", request: request("live") as never });
    await flushPromises();
    const live = (await guest.getSentMessages()).filter(
      (message) => (message as { type?: string }).type === "interaction_preview",
    ) as { requestId: string; answer: { type: string } }[];
    expect(live[live.length - 1]).toMatchObject({
      requestId: "live",
      answer: { type: "preview" },
    });
    adapter.dispose();
  });

  // The preview must NOT take the mutating arm's delivery path.
  it("does not broadcast, persist or run the AI loop for a preview", async () => {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    await flushPromises();
    persistenceMocks.saveP2PHostSession.mockClear();
    mocks.getViewerSnapshot.mockClear();
    mocks.getViewerTransitionSnapshot.mockClear();
    const before = (await guest.getSentMessages()).length;

    await guest.simulateData({ type: "preview_interaction", request: request("req-1") as never });
    await flushPromises();

    const after = await guest.getSentMessages();
    // Exactly one new frame: the answer. A `state_update` fan-out or a snapshot
    // publish would add more.
    expect(after.length).toBe(before + 1);
    expect((after[after.length - 1] as { type?: string }).type).toBe("interaction_preview");
    expect(persistenceMocks.saveP2PHostSession).not.toHaveBeenCalled();
    expect(mocks.getViewerSnapshot).not.toHaveBeenCalled();
    expect(mocks.getViewerTransitionSnapshot).not.toHaveBeenCalled();

    // Reach guard: a real submission on the same connection DOES take those
    // paths, so the absences above are the preview arm and not a dead host.
    await guest.simulateData({
      type: "interaction",
      senderPlayerId: 1,
      submission: { interactionId: "interaction-1", response: { type: "choose", data: { choiceId: "a" } } } as never,
    });
    await flushPromises();
    expect(mocks.getViewerTransitionSnapshot).toHaveBeenCalled();
    adapter.dispose();
  });
});

describe("NativeP2PBridge — dispose during a native client's handshake", () => {
  type BridgeView = { clients: Map<number, unknown> };
  const bridgeOf = (adapter: P2PHostAdapter) =>
    (adapter as unknown as { nativeBridge: BridgeView }).nativeBridge;
  const fireLatestSessionAttached = (attachment: typeof NATIVE_HOST_ATTACHMENT) => {
    const { calls } = nativeWebSocketMocks.onEvent.mock;
    const onNativeEvent = calls[calls.length - 1][0] as (event: WsAdapterEvent) => void;
    onNativeEvent({ type: "sessionAttached", attachment } as unknown as WsAdapterEvent);
  };
  function makeNativeResumeHost() {
    const { peer, onGuestConnected } = createFakePeer();
    const hostDeckData = {
      player: { main_deck: ["Mountain"], sideboard: [] },
      opponent: { main_deck: ["Forest"], sideboard: [] },
      ai_decks: [],
    };
    return new P2PHostAdapter(hostDeckData, peer as unknown as Peer, onGuestConnected, 2, commanderConfig(), undefined, 5_000, undefined, true, undefined, {
      gameId: "native-resume-dispose",
      roomCode: "ABCDE",
      resumeData: {
        session: {
          gameId: "native-resume-dispose",
          roomCode: "ABCDE",
          sessionKey: "native-resume-dispose-session",
          useBroker: false,
          playerTokens: {},
          guestDecks: {},
          kickedTokens: [],
          eliminatedSeats: [],
          playerCount: 2,
          hostDeckData,
          gameStarted: true,
          nativeSession: {
            gameCode: "native-game",
            fullKey: { game_code: "native-game", generation: 1 },
            playerTokens: { 0: "native-host-token", 1: "native-guest-token" },
          },
        },
      },
    }, {});
  }

  it("host bring-up: the disposed bridge registers the client at neither site and disposes it", async () => {
    const { adapter } = makeNativeHost();
    const hostAttachment = deferred<typeof NATIVE_HOST_ATTACHMENT>();
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockImplementationOnce(() => hostAttachment.promise);
    const init = adapter.initialize().catch(() => undefined);
    await flushPromises(10);
    expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledOnce();
    const bridge = bridgeOf(adapter);

    adapter.dispose();
    fireLatestSessionAttached(NATIVE_HOST_ATTACHMENT);
    hostAttachment.resolve(NATIVE_HOST_ATTACHMENT);
    await init;
    await flushPromises(10);

    expect(bridge.clients.size).toBe(0);
    expect(nativeWebSocketMocks.dispose).toHaveBeenCalledOnce();
  });

  it.each([
    { host: "fresh host", make: () => makeNativeHost().adapter },
    { host: "resume", make: makeNativeResumeHost },
  ])("$host: a dispose during the engine load dials no client and disposes the one it built", async ({ make }) => {
    const adapter = make();
    const engineLoad = deferred<undefined>();
    mocks.initialize.mockImplementationOnce(() => engineLoad.promise);
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT);
    const init = adapter.initialize().catch(() => undefined);
    await flushPromises(10);

    adapter.dispose();
    engineLoad.resolve(undefined);
    await init;
    await flushPromises(10);

    expect(nativeWebSocketMocks.initializePregame).not.toHaveBeenCalled();
    expect(nativeWebSocketMocks.dispose).toHaveBeenCalledOnce();
  });

  it("resume: a dispose during seat 0's reconnect dials no later seat", async () => {
    const adapter = makeNativeResumeHost();
    const hostAttachment = deferred<typeof NATIVE_HOST_ATTACHMENT>();
    nativeWebSocketMocks.initializePregame
      .mockImplementationOnce(() => hostAttachment.promise)
      .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
    const init = adapter.initialize().catch(() => undefined);
    await flushPromises(10);
    expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledOnce();
    const bridge = bridgeOf(adapter);

    adapter.dispose();
    fireLatestSessionAttached(NATIVE_HOST_ATTACHMENT);
    hostAttachment.resolve(NATIVE_HOST_ATTACHMENT);
    await init;
    await flushPromises(10);

    expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledOnce();
    expect(bridge.clients.size).toBe(0);
    expect(nativeWebSocketMocks.dispose).toHaveBeenCalledOnce();
  });

  it("guest attachment: disposes the attached host once and the in-flight guest, holding neither", async () => {
    const { adapter, emitConnection } = makeNativeHost();
    const guestAttachment = deferred<typeof NATIVE_GUEST_ATTACHMENT>();
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame
      .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
      .mockImplementationOnce(() => guestAttachment.promise);
    await adapter.initialize();
    await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
    });
    await flushPromises(10);
    expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(2);
    const bridge = bridgeOf(adapter);

    adapter.dispose();
    fireLatestSessionAttached(NATIVE_GUEST_ATTACHMENT);
    guestAttachment.resolve(NATIVE_GUEST_ATTACHMENT);
    await flushPromises(20);

    expect(bridge.clients.size).toBe(0);
    expect(nativeWebSocketMocks.dispose).toHaveBeenCalledTimes(2);
  });

  it("control: a dispose after the handshake settles disposes the client once", async () => {
    const { adapter } = makeNativeHost();
    nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
    nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT);
    await adapter.initialize();
    const bridge = bridgeOf(adapter);
    expect(bridge.clients.size).toBe(1);

    adapter.dispose();

    expect(bridge.clients.size).toBe(0);
    expect(nativeWebSocketMocks.dispose).toHaveBeenCalledOnce();
  });
  describe("a dispose mid-handshake rejects the parked slot wait", () => {
    const parked = new Map<object, Array<(error: Error) => void>>();
    const park = (client: object) =>
      new Promise<never>((_, reject) => parked.set(client, [...(parked.get(client) ?? []), reject]));
    const parkThisPregame = function (this: object) {
      return park(this);
    };
    const unhandled: unknown[] = [];
    const onUnhandled = (reason: unknown) => unhandled.push(reason);
    let prior: NodeJS.UnhandledRejectionListener[] = [];

    beforeEach(() => {
      parked.clear();
      unhandled.length = 0;
      // Mirrors `WebSocketAdapter.dispose`: the disposed client's parked handshake and slot wait reject.
      nativeWebSocketMocks.dispose.mockImplementation(function (this: object) {
        for (const reject of parked.get(this) ?? []) reject(new Error("Adapter disposed"));
        parked.delete(this);
      });
      prior = process.listeners("unhandledRejection");
      process.removeAllListeners("unhandledRejection");
      process.on("unhandledRejection", onUnhandled);
      vi.spyOn(console, "warn").mockImplementation(() => {});
    });

    afterEach(() => {
      process.off("unhandledRejection", onUnhandled);
      for (const listener of prior) process.on("unhandledRejection", listener);
      nativeWebSocketMocks.parkSlots = undefined;
      nativeWebSocketMocks.parkStarted = undefined;
      nativeWebSocketMocks.dispose.mockReset();
      vi.mocked(console.warn).mockRestore();
    });

    it("fresh host: leaves no unhandled rejection", async () => {
      const { adapter } = makeNativeHost();
      nativeWebSocketMocks.parkSlots = park;
      nativeWebSocketMocks.initializePregame.mockImplementationOnce(parkThisPregame);
      let settled = false;
      void adapter.initialize().catch(() => undefined).finally(() => { settled = true; });
      await flushPromises(10);
      expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledOnce();

      adapter.dispose();
      await new Promise((resolve) => setTimeout(resolve, 0));

      expect(settled).toBe(true);
      expect(unhandled).toEqual([]);
    });

    it("guest attachment: leaves no unhandled rejection", async () => {
      const { adapter, emitConnection } = makeNativeHost();
      nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
      nativeWebSocketMocks.initializePregame
        .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
        .mockImplementationOnce(parkThisPregame);
      await adapter.initialize();
      nativeWebSocketMocks.parkSlots = park;
      await joinGuest(emitConnection, {
        type: "guest_deck",
        deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
      });
      await flushPromises(10);
      expect(nativeWebSocketMocks.initializePregame).toHaveBeenCalledTimes(2);

      adapter.dispose();
      await new Promise((resolve) => setTimeout(resolve, 0));

      expect(console.warn).toHaveBeenCalledWith("[P2PHost] native guest attachment failed; using WASM host", expect.anything());
      expect(unhandled).toEqual([]);
    });

    it("start: a dispose during the Start round trip leaves no unhandled rejection", async () => {
      const { adapter, emitConnection } = makeNativeHost();
      nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
      nativeWebSocketMocks.initializePregame
        .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
        .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
      await adapter.initialize();
      await joinGuest(emitConnection, {
        type: "guest_deck",
        deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
      });
      await flushPromises(10);
      nativeWebSocketMocks.parkStarted = park;
      nativeWebSocketMocks.sendSeatMutation.mockImplementation(parkThisPregame);
      let settled = false;
      void adapter.startPregameGame().catch(() => undefined).finally(() => { settled = true; });
      await flushPromises(10);
      expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenCalledWith({ type: "Start" });

      adapter.dispose();
      await new Promise((resolve) => setTimeout(resolve, 0));

      expect(settled).toBe(true);
      expect(unhandled).toEqual([]);
    });
  });
});


describe("P2PHostAdapter — contest input", () => {
  const RUNNING = { id: 9, players: [0, 1] as [number, number] };
  const driveResult = (contest: typeof RUNNING | null) => ({
    step: "Unchanged",
    events: [],
    log_entries: [],
    contest,
  });
  const lastBatch = () => {
    const calls = mocks.driveContest.mock.calls;
    return calls[calls.length - 1] as unknown as [
      number,
      number[],
      Array<{ contest: number; player: number; seq: number }>,
      number[],
    ];
  };

  async function hostWithGuest() {
    const { adapter, emitConnection } = makeHost(2);
    await adapter.initialize();
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: [], sideboard: [] } },
    });
    await adapter.initializeGame();
    return { adapter, guest };
  }

  beforeEach(() => {
    mocks.driveContest.mockReset();
    mocks.driveContest.mockResolvedValue(driveResult(null));
  });

  it("buffers no guest click outside a contest, however many arrive", async () => {
    const { adapter, guest } = await hostWithGuest();
    for (let seq = 1; seq <= 500; seq++) {
      await guest.simulateData({ type: "contest_click", contest: 9, seq });
    }

    // Nothing was held back: outside a contest the queue stays empty, so ordinary play
    // cannot grow host memory (this is the invariant — a later contest discarding
    // stale input would hide a leak, not prevent it).
    const held = (adapter as unknown as { guestContestClicks: { drain(): unknown[] } })
      .guestContestClicks;
    expect(held.drain()).toEqual([]);

    // The contest begins; the very first tick reports it.
    mocks.driveContest.mockResolvedValue(driveResult(RUNNING));
    await adapter.driveContest(1_000, [], []);
    await adapter.driveContest(1_050, [], []);

    expect(lastBatch()[2]).toEqual([]);
    adapter.dispose();
  });

  it("accepts only the running contest's seats, identity and well-formed sequences, mixed with valid clicks", async () => {
    const { adapter, guest } = await hostWithGuest();
    mocks.driveContest.mockResolvedValue(driveResult(RUNNING));
    await adapter.driveContest(1_000, [], []);

    const malformed: unknown[] = [-1, 1.5, 2 ** 32, Number.NaN, "7", null];
    for (const [index, seq] of malformed.entries()) {
      await guest.simulateData({ type: "contest_click", contest: 9, seq } as never);
      await guest.simulateData({ type: "contest_click", contest: 9, seq: index + 1 });
    }
    await guest.simulateData({ type: "contest_click", contest: 8, seq: 1 }); // earlier contest

    await adapter.driveContest(1_050, [], []);

    const batch = lastBatch()[2];
    expect(batch.map((click) => [click.contest, click.player, click.seq])).toEqual(
      [1, 2, 3, 4, 5, 6].map((seq) => [9, 1, seq]),
    );
    adapter.dispose();
  });

  it("bounds a flood inside a contest", async () => {
    const { adapter, guest } = await hostWithGuest();
    mocks.driveContest.mockResolvedValue(driveResult(RUNNING));
    await adapter.driveContest(1_000, [], []);

    for (let seq = 1; seq <= 5_000; seq++) {
      await guest.simulateData({ type: "contest_click", contest: 9, seq });
    }
    await adapter.driveContest(1_050, [], []);

    expect(lastBatch()[2].length).toBeLessThanOrEqual(64);
    expect(lastBatch()[2].length).toBeGreaterThan(0);
    adapter.dispose();
  });

  it("keeps ticking the contest while a seat is away and tells the engine who is away", async () => {
    const { adapter, guest } = await hostWithGuest();
    mocks.driveContest.mockResolvedValue(driveResult(RUNNING));
    await adapter.driveContest(1_000, [], []);
    expect(lastBatch()[3]).toEqual([]);

    guest.simulateClose();
    await flushPromises(10);
    expect((adapter as unknown as { gameRunState: string }).gameRunState).toBe("paused-disconnect");

    mocks.driveContest.mockClear();
    await adapter.driveContest(2_000, [], []);

    expect(mocks.driveContest).toHaveBeenCalledTimes(1);
    expect(lastBatch()[3]).toEqual([1]);
    adapter.dispose();
  });

  it("keeps a guest's buffered click when the engine rejects the drive, and counts it once", async () => {
    const { adapter, guest } = await hostWithGuest();
    mocks.driveContest.mockResolvedValue(driveResult(RUNNING));
    await adapter.driveContest(1_000, [], []);
    await guest.simulateData({ type: "contest_click", contest: 9, seq: 1 });

    mocks.driveContest.mockRejectedValueOnce(new Error("engine busy"));
    await expect(adapter.driveContest(1_050, [], [])).rejects.toThrow("engine busy");
    expect(lastBatch()[2]).toEqual([expect.objectContaining({ player: 1, seq: 1, contest: 9 })]);

    mocks.driveContest.mockClear();
    mocks.driveContest.mockResolvedValue(driveResult(RUNNING));
    await adapter.driveContest(1_100, [], []);
    expect(lastBatch()[2]).toEqual([expect.objectContaining({ player: 1, seq: 1, contest: 9 })]);

    await adapter.driveContest(1_150, [], []);
    expect(lastBatch()[2]).toEqual([]);
    adapter.dispose();
  });

  it("does not bring back a click addressed to a contest that has since ended", async () => {
    const { adapter, guest } = await hostWithGuest();
    mocks.driveContest.mockResolvedValue(driveResult(RUNNING));
    await adapter.driveContest(1_000, [], []);
    await guest.simulateData({ type: "contest_click", contest: 9, seq: 1 });

    // The failed drive's retry finds a different contest running: the click is gone.
    mocks.driveContest.mockRejectedValueOnce(new Error("engine busy"));
    await expect(adapter.driveContest(1_050, [], [])).rejects.toThrow();
    mocks.driveContest.mockResolvedValue(driveResult({ ...RUNNING, id: 10 }));
    await adapter.driveContest(1_100, [], []);
    mocks.driveContest.mockClear();
    await adapter.driveContest(1_150, [], []);

    expect(lastBatch()[2]).toEqual([]);
    adapter.dispose();
  });

  describe("publication", () => {
    const resolved = {
      type: "PhysicalContestResolved",
      data: { kind: "Staring", participants: [0, 1], result: { type: "Cancelled", data: "HostAborted" } },
    };

    it("publishes a settled contest to the host before the AI plays on, and owns that commit", async () => {
      const { adapter } = await hostWithGuest();
      const published = vi.fn();
      adapter.onEvent(published);
      mocks.driveContest.mockResolvedValueOnce({
        step: "Settled",
        events: [resolved as never],
        log_entries: [],
        contest: null,
      });
      published.mockClear();
      mocks.getState.mockClear();

      const result = await adapter.driveContest(1_000, [], []);

      const resolution = published.mock.calls.findIndex(
        ([event]) =>
          event.type === "stateChanged"
          && event.events.some((e: { type: string }) => e.type === "PhysicalContestResolved"),
      );
      expect(resolution, "the host must be told the contest resolved").toBeGreaterThanOrEqual(0);
      // The AI loop reads the engine state first thing: publication has to precede it,
      // because the AI's own snapshots unmount the contest.
      const aiLoopReads = mocks.getState.mock.invocationCallOrder;
      expect(aiLoopReads.length).toBeGreaterThan(0);
      expect(published.mock.invocationCallOrder[resolution]).toBeLessThan(
        Math.max(...aiLoopReads),
      );
      expect(result.published).toBe(true);
      adapter.dispose();
    });

    it("keeps an accepted settlement when the host snapshot read fails once, and delivers it exactly once", async () => {
      const { adapter } = await hostWithGuest();
      const published = vi.fn();
      adapter.onEvent(published);
      const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
      mocks.driveContest
        .mockResolvedValueOnce({
          step: "Settled",
          events: [resolved as never],
          log_entries: [],
          contest: null,
        })
        // The engine has settled: from here on it reports NotInContest.
        .mockResolvedValue(driveResult(null));
      mocks.getSnapshot.mockRejectedValueOnce(new Error("worker restarting"));
      published.mockClear();

      const first = await adapter.driveContest(1_000, [], []);

      const resolutionFrames = () =>
        published.mock.calls.filter(
          ([event]) =>
            event.type === "stateChanged"
            && event.events.some((e: { type: string }) => e.type === "PhysicalContestResolved"),
        );
      // The adapter owns the commit, and nothing reached the host yet.
      expect(first.published).toBe(true);
      expect(resolutionFrames()).toHaveLength(0);

      await adapter.driveContest(1_050, [], []);
      await adapter.driveContest(1_100, [], []);

      expect(resolutionFrames()).toHaveLength(1);
      consoleError.mockRestore();
      adapter.dispose();
    });

    it.each([
      { read: "is pending", fails: false },
      { read: "failed and is retried", fails: true },
    ])("a guest dropping out while the host's board read $read overtakes the waiting failure", async ({ fails }) => {
      const { adapter, guest } = await hostWithGuest();
      const failure: GameEvent = { type: "StackResolved", data: { object_id: 7, outcome: "AllTargetsIllegal" } };
      const delivered: GameEvent[][] = [];
      adapter.onEvent((event) => {
        if (event.type === "stateChanged" && event.events.includes(failure)) delivered.push(event.events);
      });
      const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
      mocks.driveContest
        .mockResolvedValueOnce({ step: "Settled", events: [failure as never], log_entries: [], contest: null })
        .mockResolvedValue(driveResult(null));
      const board = await mocks.getSnapshot();
      let read!: () => void;
      mocks.getSnapshot.mockImplementationOnce(() => new Promise((resolve, reject) => {
        read = () => { if (fails) reject(new Error("worker restarting")); else resolve(board); };
      }));

      const settled = adapter.driveContest(1_000, [], []);
      await vi.waitFor(() => expect(read).toBeDefined());
      guest.simulateClose();
      await flushPromises();
      read();
      await settled;
      if (fails) await adapter.driveContest(1_050, [], []);

      expect(delivered).toHaveLength(1);
      expect(announcedSince(arrivedNow(delivered[0]))).toEqual([]);
      consoleError.mockRestore();
      adapter.dispose();
    });

    // The overlay's interval exists only while the host's store already shows the contest,
    // so a publication that fails on the way IN, or on the way OUT through a game end,
    // has no ticking component to retry it. The adapter owns that retry itself.
    describe("an owned retry for retained host publications", () => {
      const logEntry = { message: "the contest resolved" } as never;
      const gameOver = { type: "GameOver", data: { winner: 0 } };

      beforeEach(() => {
        vi.useFakeTimers();
      });
      afterEach(() => {
        vi.useRealTimers();
      });

      const retryArmed = (adapter: unknown) =>
        (adapter as { hostPublicationTimer: unknown }).hostPublicationTimer !== null;
      const settle = async () => {
        await flushPromises(30);
        await vi.advanceTimersByTimeAsync(0);
        await flushPromises(30);
      };
      const stateFrames = (published: ReturnType<typeof vi.fn>) =>
        published.mock.calls
          .map(([event]) => event as { type: string; events?: Array<{ type: string }>; logEntries?: unknown[] })
          .filter((event) => event.type === "stateChanged");
      const resolutionFrames = (published: ReturnType<typeof vi.fn>) =>
        stateFrames(published).filter((event) =>
          event.events?.some((e) => e.type === "PhysicalContestResolved"),
        );

      it("delivers a contest entered by a guest action once the first host publication has failed, with no overlay ticking", async () => {
        const { adapter, guest } = await hostWithGuest();
        const published = vi.fn();
        adapter.onEvent(published);
        const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
        mocks.submitAction.mockResolvedValueOnce({
          events: [resolved],
          log_entries: [logEntry],
        } as never);
        mocks.getSnapshot.mockRejectedValueOnce(new Error("worker restarting"));
        const sentBefore = (await guest.getSentMessages()).length;
        published.mockClear();

        await guest.simulateData({
          type: "action",
          senderPlayerId: 1,
          action: { type: "PassPriority" },
        });
        await settle();

        // The guests heard the accepted action; the host's own screen did not.
        expect((await guest.getSentMessages()).length).toBeGreaterThan(sentBefore);
        expect(resolutionFrames(published)).toHaveLength(0);
        expect(retryArmed(adapter), "the adapter armed its own retry").toBe(true);
        expect(mocks.driveContest).not.toHaveBeenCalled();

        const sentAfterAction = (await guest.getSentMessages()).length;
        await vi.advanceTimersByTimeAsync(1_000);
        await settle();

        const delivered = resolutionFrames(published);
        expect(delivered).toHaveLength(1);
        expect(delivered[0].logEntries).toEqual([logEntry]);
        // The retry served the host's store only: nothing was replayed to the guests.
        expect((await guest.getSentMessages()).length).toBe(sentAfterAction);
        // Delivered, so the retry stands down and nothing is delivered twice.
        expect(retryArmed(adapter)).toBe(false);
        await vi.advanceTimersByTimeAsync(10_000);
        expect(resolutionFrames(published)).toHaveLength(1);
        consoleError.mockRestore();
        adapter.dispose();
      });

      it.each([
        ["the close publishes what the failed settlement owed, then the terminal statement", 1],
        ["a close that still cannot publish waits for the retry, then delivers in order", 2],
      ])("a game-ending settlement: %s", async (_name, failures) => {
        const { adapter, guest } = await hostWithGuest();
        const published = vi.fn();
        adapter.onEvent(published);
        const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
        const priorState = mocks.getState.getMockImplementation();
        const priorViewer = mocks.getViewerSnapshot.getMockImplementation();
        try {
          mocks.getState.mockResolvedValue({ players: [], objects: {}, waiting_for: gameOver } as never);
          mocks.getViewerSnapshot.mockImplementation(async (pid: number) => ({
            state: { filteredFor: pid, players: [], waiting_for: gameOver },
            actions: [],
            autoPassRecommended: false,
          }) as never);
          mocks.submitAction.mockResolvedValueOnce({
            events: [resolved],
            log_entries: [logEntry],
          } as never);
          // Publication of the settlement fails; the close's own read works; and, in the
          // second shape, so does the close's attempt to deliver what was owed.
          const original = mocks.getSnapshot.getMockImplementation()!;
          mocks.getSnapshot.mockRejectedValueOnce(new Error("worker restarting"));
          mocks.getSnapshot.mockImplementationOnce(original);
          if (failures === 2) mocks.getSnapshot.mockRejectedValueOnce(new Error("still restarting"));
          published.mockClear();

          await guest.simulateData({
            type: "action",
            senderPlayerId: 1,
            action: { type: "PassPriority" },
          });
          await settle();

          const sent = (await guest.getSentMessages()) as Array<{ type?: string }>;
          expect(sent.filter((m) => m.type === "terminal_result")).toHaveLength(1);
          if (failures === 2) {
            // The statement unmounts the host's board: it must not overtake the events.
            expect(resolutionFrames(published)).toHaveLength(0);
            expect(published.mock.calls.filter(([e]) => e.type === "terminalResult")).toHaveLength(0);
            await vi.advanceTimersByTimeAsync(1_000);
            await settle();
          }

          const types = published.mock.calls.map(([event]) => event.type as string);
          expect(resolutionFrames(published)).toHaveLength(1);
          expect(resolutionFrames(published)[0].logEntries).toEqual([logEntry]);
          expect(types.filter((t) => t === "terminalResult")).toHaveLength(1);
          const resolutionAt = published.mock.calls.findIndex(
            ([event]) =>
              event.type === "stateChanged"
              && event.events.some((e: { type: string }) => e.type === "PhysicalContestResolved"),
          );
          expect(resolutionAt).toBeLessThan(types.indexOf("terminalResult"));
          expect(retryArmed(adapter)).toBe(false);
          await vi.advanceTimersByTimeAsync(10_000);
          expect(resolutionFrames(published)).toHaveLength(1);
          expect(
            published.mock.calls.filter(([e]) => e.type === "terminalResult"),
          ).toHaveLength(1);
        } finally {
          mocks.getState.mockImplementation(priorState!);
          mocks.getViewerSnapshot.mockImplementation(priorViewer!);
          consoleError.mockRestore();
          adapter.dispose();
        }
      });

      it("an Active/resume-Updated fixture: preserves host and guest inputs across repeated snapshot failures and later recovery", async () => {
        const { adapter, guest } = await hostWithGuest();
        const published = vi.fn();
        adapter.onEvent(published);
        const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
        const priorState = mocks.getState.getMockImplementation();
        const priorViewer = mocks.getViewerSnapshot.getMockImplementation();
        const originalSnapshot = mocks.getSnapshot.getMockImplementation()!;

        // 1. Connectivity resume / clock advance produces an Updated snapshot while the contest
        // remains Active. The host snapshot read fails, retaining the transition in the adapter.
        mocks.driveContest.mockResolvedValueOnce({
          step: "Updated",
          events: [{ type: "ContestTick" } as never],
          log_entries: [],
          contest: RUNNING,
        });
        mocks.getSnapshot.mockRejectedValueOnce(new Error("snapshot failed 1"));

        const firstResult = await adapter.driveContest(1_000, [], []);
        expect(firstResult.published).toBe(true);
        expect(retryArmed(adapter)).toBe(true);

        // 2. Host clicks accumulate in the production contest store; guest clicks arrive over wire.
        useContestStore.getState().reset();
        const hostClick1 = { contest: 9, player: 0, seq: 1, at_ms: 1_020 };
        useContestStore.getState().bufferClick(hostClick1);
        await guest.simulateData({ type: "contest_click", contest: 9, seq: 1 });

        // Mount the production overlay driving this adapter.
        useGameStore.setState({
          adapter,
          gameMode: "ai",
          gameSessionGeneration: 1,
          waitingFor: {
            type: "PhysicalContest",
            data: {
              contest: {
                id: 9,
                kind: "Staring",
                phase: "Active",
                config: {
                  countdown_ms: 3000,
                  inactivity_timeout_ms: 2000,
                  reconnect_grace_ms: 10000,
                  settle_window_ms: 150,
                  max_active_ms: 300000,
                },
                contestants: [
                  { player: 0, clicks: 0, last_activity_ms: 0, last_seq: null, connection: "Connected" },
                  { player: 1, clicks: 0, last_activity_ms: 0, last_seq: null, connection: "Connected" },
                ],
                clock_ms: 1000,
                go_at_ms: 1000,
              },
              source_id: 1,
            },
          },
        });
        render(React.createElement(ContestOverlay));

        try {
          // 3. Repeated snapshot failure 2: overlay ticks, attempts drive, settleOwedHostPublication fails,
          // driveContest rejects, overlay restores hostClick1, guest click remains buffered in adapter.
          mocks.getSnapshot.mockRejectedValueOnce(new Error("snapshot failed 2"));
          await act(async () => {
            await vi.advanceTimersByTimeAsync(60);
          });
          expect(useContestStore.getState().pendingClicks).toEqual([hostClick1]);

          // 4. More clicks arrive while failing.
          const hostClick2 = { contest: 9, player: 0, seq: 2, at_ms: 1_040 };
          useContestStore.getState().bufferClick(hostClick2);
          await guest.simulateData({ type: "contest_click", contest: 9, seq: 2 });

          // 5. Repeated snapshot failure 3: overlay ticks again, throws again, restores both host clicks.
          mocks.getSnapshot.mockRejectedValueOnce(new Error("snapshot failed 3"));
          await act(async () => {
            await vi.advanceTimersByTimeAsync(60);
          });
          expect(useContestStore.getState().pendingClicks).toEqual([hostClick1, hostClick2]);

          // 6. Recovery: snapshot read succeeds.
          mocks.getSnapshot.mockImplementation(originalSnapshot);
          mocks.driveContest.mockClear();
          mocks.driveContest.mockResolvedValueOnce(driveResult(RUNNING));

          await act(async () => {
            await vi.advanceTimersByTimeAsync(60);
          });

          // Overlay drained and forwarded host clicks; adapter drained guest clicks;
          // all four clicks reached the engine without input loss!
          expect(useContestStore.getState().pendingClicks).toEqual([]);
          expect(mocks.driveContest).toHaveBeenCalledTimes(1);
          const submittedClicks = mocks.driveContest.mock.calls[0][2] as Array<{ player: number; seq: number }>;
          expect(submittedClicks).toHaveLength(4);
          expect(submittedClicks.filter((c) => c.player === 0).map((c) => c.seq)).toEqual([1, 2]);
          expect(submittedClicks.filter((c) => c.player === 1).map((c) => c.seq)).toEqual([1, 2]);
        } finally {
          cleanup();
          useGameStore.setState({ waitingFor: null, adapter: null });
          useContestStore.getState().reset();
          mocks.getState.mockImplementation(priorState!);
          mocks.getViewerSnapshot.mockImplementation(priorViewer!);
          consoleError.mockRestore();
          adapter.dispose();
        }
      });
    });

    it("leaves an unchanged tick unpublished for the caller", async () => {
      const { adapter } = await hostWithGuest();
      mocks.driveContest.mockResolvedValueOnce(driveResult(RUNNING));

      const result = await adapter.driveContest(1_000, [], []);

      expect(result.published).toBeUndefined();
      adapter.dispose();
    });
  });

  it("does not claim a click when this engine hosts the contest itself", async () => {
    const { adapter } = await hostWithGuest();
    expect(adapter.submitContestClick(9, 1)).toBe(false);
    adapter.dispose();
  });

  describe("native host", () => {
    afterEach(() => {
      nativeWebSocketMocks.submitContestClick.mockClear();
    });

    async function nativeHostWithGuest() {
      const { adapter, emitConnection } = makeNativeHost(2);
      nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
      nativeWebSocketMocks.initializePregame
        .mockResolvedValueOnce(NATIVE_HOST_ATTACHMENT)
        .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, {
        type: "guest_deck",
        deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
      });
      await flushPromises(20);
      markStarted(adapter);
      return { adapter, guest };
    }

    it("relays a guest's click over that guest's own authenticated seat socket", async () => {
      const { adapter, guest } = await nativeHostWithGuest();

      await guest.simulateData({ type: "contest_click", contest: 9, seq: 3 });

      expect(nativeWebSocketMocks.submitContestClick).toHaveBeenCalledWith(1, 9, 3);
      adapter.dispose();
    });

    it("relays the host seat's own click over the host's socket and takes ownership of it", async () => {
      const { adapter } = await nativeHostWithGuest();

      expect(adapter.submitContestClick(9, 4)).toBe(true);

      expect(nativeWebSocketMocks.submitContestClick).toHaveBeenCalledWith(0, 9, 4);
      adapter.dispose();
    });

    /** A started two-seat native game whose guest is attached on its own loopback. */
    async function startedNativeHostWithGuest(fullKey?: { game_code: string; generation: number }) {
      const { adapter, emitConnection } = makeNativeHost(2);
      nativeWebSocketMocks.waitForPlayerSlots.mockResolvedValue([]);
      nativeWebSocketMocks.initializePregame
        .mockResolvedValueOnce(fullKey ? { ...NATIVE_HOST_ATTACHMENT, fullKey } : NATIVE_HOST_ATTACHMENT)
        .mockResolvedValueOnce(fullKey ? { ...NATIVE_GUEST_ATTACHMENT, fullKey } : NATIVE_GUEST_ATTACHMENT);
      await adapter.initialize();
      const guest = await joinGuest(emitConnection, {
        type: "guest_deck",
        deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
      });
      await flushPromises(20);
      const start = adapter.initializeGame();
      await vi.waitFor(() =>
        expect(nativeWebSocketMocks.sendSeatMutation).toHaveBeenCalledWith({ type: "Start" }),
      );
      const snapshot: EngineSnapshot = {
        state: remoteState("native contest game started"),
        legalResult: { actions: [], autoPassRecommended: false },
        seq: 1,
      };
      const emitView = (listenerIndex: number, revision: number) =>
        (nativeWebSocketMocks.onEvent.mock.calls[listenerIndex][0] as (event: WsAdapterEvent) => void)({
          type: "stateChanged",
          snapshot,
          events: [],
          serverRevision: revision,
        });
      emitView(0, 1);
      emitView(1, 1);
      await start;
      await flushPromises(20);
      return { adapter, emitConnection, guest, emitView, snapshot };
    }

    it("tells the engine authority a dropped guest is away, and that it returned", async () => {
      const { adapter, emitConnection, guest, emitView } = await startedNativeHostWithGuest();
      expect(nativeWebSocketMocks.openSockets.has(1)).toBe(true);
      const setup = (await guest.getSentMessages()).find(
        (message): message is { type: "game_setup"; playerToken: string } =>
          (message as { type?: string }).type === "game_setup",
      );
      expect(setup).toBeDefined();

      guest.simulateClose();
      await flushPromises(20);

      // The authority reads a seat's presence from that seat's own socket: it must close,
      // or a running contest would never pause for the absentee.
      expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false);
      expect(nativeWebSocketMocks.openSockets.has(0)).toBe(true);

      // Its clicks cannot be relayed while it is away.
      nativeWebSocketMocks.submitContestClick.mockClear();
      await guest.simulateData({ type: "contest_click", contest: 9, seq: 1 });
      expect(nativeWebSocketMocks.submitContestClick).not.toHaveBeenCalled();

      // On return the seat reattaches (token preserved) and is handed the view it got.
      nativeWebSocketMocks.initializePregame.mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
      const calls = nativeWebSocketMocks.initializePregame.mock.calls.length;
      const returning = joinGuest(emitConnection, {
        type: "reconnect",
        playerToken: setup!.playerToken,
      });
      await vi.waitFor(() =>
        expect(nativeWebSocketMocks.initializePregame.mock.calls.length).toBe(calls + 1),
      );
      await flushPromises(5);
      emitView(nativeWebSocketMocks.onEvent.mock.calls.length - 1, 2);
      const reconnect = await returning;
      await flushPromises(20);

      expect(nativeWebSocketMocks.openSockets.has(1)).toBe(true);
      expect(await reconnect.getSentMessages()).toContainEqual(
        expect.objectContaining({ type: "reconnect_ack", assignedPlayerId: 1, revision: 2 }),
      );
      // And its clicks flow again.
      await reconnect.simulateData({ type: "contest_click", contest: 9, seq: 2 });
      expect(nativeWebSocketMocks.submitContestClick).toHaveBeenCalledWith(1, 9, 2);
      adapter.dispose();
    });

    it("keeps a seat away when its loopback cannot be reattached", async () => {
      const { adapter, emitConnection, guest } = await startedNativeHostWithGuest();
      const setup = (await guest.getSentMessages()).find(
        (message): message is { type: "game_setup"; playerToken: string } =>
          (message as { type?: string }).type === "game_setup",
      );
      guest.simulateClose();
      await flushPromises(20);

      nativeWebSocketMocks.initializePregame.mockRejectedValueOnce(new Error("loopback refused"));
      const reconnect = await joinGuest(emitConnection, {
        type: "reconnect",
        playerToken: setup!.playerToken,
      });
      await flushPromises(40);

      expect(await reconnect.getSentMessages()).toContainEqual(
        expect.objectContaining({ type: "reconnect_rejected" }),
      );
      expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false);
      adapter.dispose();
    });

    it("keeps a dropped seat suspended when a reconciled Concede did not commit", async () => {
      const { adapter, guest } = await startedNativeHostWithGuest();
      const host = adapter as unknown as {
        nativeBridge: { isGuestAttached: (playerId: number) => boolean };
        disconnectedSeats: Map<number, unknown>;
        eliminatedSeats: Set<number>;
        concedingSeats: Set<number>;
        gameRunState: string;
      };
      expect(host.nativeBridge.isGuestAttached(1)).toBe(true);

      // A real drop: the host suspends the seat's loopback so the engine sees it gone.
      guest.simulateClose();
      await flushPromises(20);
      expect(host.disconnectedSeats.has(1)).toBe(true);
      expect(host.nativeBridge.isGuestAttached(1)).toBe(false);

      // "Continue without them" reattaches the seat to send the Concede, whose
      // response is lost; the fresh reconnect then proves it did not commit.
      nativeWebSocketMocks.initializePregame
        .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT)
        .mockResolvedValueOnce(NATIVE_GUEST_ATTACHMENT);
      nativeWebSocketMocks.submitAction.mockRejectedValueOnce(new Error("response lost after send"));
      const attachments = nativeWebSocketMocks.initializePregame.mock.calls.length;
      await adapter.concedeDisconnected(1);

      // Both the send and the reconciliation really reattached the seat ...
      expect(nativeWebSocketMocks.initializePregame.mock.calls.length).toBe(attachments + 2);
      expect(host.eliminatedSeats.has(1)).toBe(false);
      expect(host.concedingSeats.has(1)).toBe(false);
      // ... and, since the seat is still away, the engine authority sees it gone again.
      expect(host.disconnectedSeats.has(1)).toBe(true);
      expect(host.nativeBridge.isGuestAttached(1)).toBe(false);
      expect(host.nativeBridge.isGuestAttached(0)).toBe(true);
      expect(host.gameRunState).toBe("paused-disconnect");
      adapter.dispose();
    });

    it("keeps a dropped seat suspended while an unreconciled Concede stays fenced", async () => {
      const { adapter, guest } = await startedNativeHostWithGuest();
      const host = adapter as unknown as {
        nativeBridge: {
          isGuestAttached: (playerId: number) => boolean;
          reattachGuest: (playerId: number) => Promise<void>;
          reconcileConcede: (playerId: number) => Promise<unknown>;
        };
        disconnectedSeats: Map<number, unknown>;
        uncertainConcedeSeats: Set<number>;
        eliminatedSeats: Set<number>;
      };
      guest.simulateClose();
      await flushPromises(20);
      expect(host.disconnectedSeats.has(1)).toBe(true);
      expect(host.nativeBridge.isGuestAttached(1)).toBe(false);

      // The reconciliation reattaches the seat and then cannot read the authority.
      const bridge = host.nativeBridge;
      vi.spyOn(bridge, "reconcileConcede").mockImplementation(async (playerId: number) => {
        await bridge.reattachGuest(playerId);
        throw new Error("authoritative view unavailable");
      });
      nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_GUEST_ATTACHMENT);

      // The Concede's own send reattached the seat and its response was lost.
      nativeWebSocketMocks.submitAction.mockRejectedValueOnce(new Error("response lost after send"));
      await adapter.concedeDisconnected(1);
      expect(host.uncertainConcedeSeats.has(1)).toBe(true);
      expect(host.eliminatedSeats.has(1)).toBe(false);
      expect(host.nativeBridge.isGuestAttached(1)).toBe(false);
      expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false);

      // The retry reconciles first: it reattaches the seat again, fails again, and
      // the still-away seat must be released again.
      const attachments = nativeWebSocketMocks.initializePregame.mock.calls.length;
      await adapter.concedeDisconnected(1);
      expect(nativeWebSocketMocks.initializePregame.mock.calls.length).toBe(attachments + 1);
      expect(host.uncertainConcedeSeats.has(1)).toBe(true);
      expect(host.nativeBridge.isGuestAttached(1)).toBe(false);
      expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false);
      adapter.dispose();
    });

    it("releases a still-away seat after a reconciled Concede reached a terminal without eliminating it", async () => {
      const { adapter, guest } = await startedNativeHostWithGuest();
      const host = adapter as unknown as {
        nativeBridge: {
          isGuestAttached: (playerId: number) => boolean;
          reattachGuest: (playerId: number) => Promise<void>;
          reconcileConcede: (playerId: number) => Promise<unknown>;
          seatReports: () => Map<number, unknown>;
          suspendGuest: (playerId: number) => void;
        };
        disconnectedSeats: Map<number, unknown>;
        eliminatedSeats: Set<number>;
      };
      guest.simulateClose();
      await flushPromises(20);
      expect(host.disconnectedSeats.has(1)).toBe(true);

      const bridge = host.nativeBridge;
      const terminal: { snapshot: EngineSnapshot; events: GameEvent[]; revision: number } = {
        snapshot: {
          state: {
            ...remoteState("terminal without elimination"),
            waiting_for: { type: "GameOver", data: { winner: 0 } },
            eliminated_players: [],
          } as unknown as GameState,
          legalResult: { actions: [], autoPassRecommended: false },
          seq: 9,
        },
        events: [],
        revision: 9,
      };
      // The reconciliation leaves the seat reattached on a live (not yet retired)
      // authority that reports a terminal in which the seat was not eliminated.
      vi.spyOn(bridge, "reconcileConcede").mockImplementation(async (playerId: number) => {
        await bridge.reattachGuest(playerId);
        return terminal;
      });
      vi.spyOn(bridge, "seatReports").mockReturnValue(new Map([[0, { kind: "view", update: terminal }]]));
      nativeWebSocketMocks.initializePregame.mockResolvedValue(NATIVE_GUEST_ATTACHMENT);
      nativeWebSocketMocks.submitAction.mockRejectedValueOnce(new Error("response lost after send"));
      // Reattaching for the send is what the authority would see; the terminal
      // reconciliation then hands back a still-attached seat.
      const suspend = vi.spyOn(bridge, "suspendGuest");

      await adapter.concedeDisconnected(1);

      expect(host.eliminatedSeats.has(1)).toBe(false);
      expect(suspend).toHaveBeenCalledWith(1);
      expect(host.nativeBridge.isGuestAttached(1)).toBe(false);
      expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false);
      adapter.dispose();
    });

    /**
     * A started native game whose guest really dropped (its loopback seat is
     * suspended, so the revision barrier no longer waits on it and its cached
     * view stays at revision 1) and whose host then conceded at revision 2. The
     * Full session is retired once it ends: any further loopback attachment is
     * refused by the server, and the guest's recipient-bound final view is
     * reachable only through its terminal delivery.
     */
    async function nativeTerminalOverSuspendedGuest(options: { commitUnavailable?: boolean } = {}) {
      const fullKey = { game_code: "native-game", generation: 4 };
      const { adapter, emitConnection, guest } = await startedNativeHostWithGuest(fullKey);
      const events: P2PAdapterEvent[] = [];
      adapter.onEvent((event) => events.push(event));
      const setup = (await guest.getSentMessages()).find(
        (message): message is { type: "game_setup"; playerToken: string } =>
          (message as { type?: string }).type === "game_setup",
      );
      expect(setup).toBeDefined();

      guest.simulateClose();
      await flushPromises(20);
      expect(nativeWebSocketMocks.openSockets.has(1)).toBe(false);

      const finalView = (playerId: number) => ({
        ...remoteState(`suspended seat terminal ${playerId}`),
        waiting_for: { type: "GameOver", data: { winner: 1 } },
        eliminated_players: [0],
        filteredFor: playerId,
      }) as unknown as GameState;
      const hostFinal = finalView(0);
      const guestFinal = finalView(1);
      const delivery = (deliveryId: string, view: GameState): FullTerminalDelivery => ({
        key: fullKey,
        terminalRevision: 2,
        deliveryId,
        credential: `${deliveryId}-credential`,
        display: { winner: 1, reason: "Full terminal reason" },
        finalView: view,
      });
      const deliveries = new Map<string, FullTerminalDelivery>([
        ["native-host-token", delivery("host-delivery", hostFinal)],
        ["native-guest-token", delivery("guest-delivery", guestFinal)],
      ]);
      nativeTerminalMocks.bootstrap.mockImplementation(async (_url, _key, playerToken) =>
        deliveries.get(playerToken ?? "") ?? null);
      // The terminal Concede retired the Full session: the server refuses every
      // reconnect for its identities, exactly as it does for a retired seat.
      nativeWebSocketMocks.initializePregame.mockRejectedValue(new Error("Full session retired"));
      if (options.commitUnavailable) terminalMocks.commitP2PTerminalResult.mockResolvedValueOnce(false);

      await adapter.sendConcede();
      expect(nativeWebSocketMocks.sentActions).toContainEqual(expect.objectContaining({
        playerId: 0,
        action: expect.objectContaining({ type: "Concede" }),
      }));
      (nativeWebSocketMocks.onEvent.mock.calls[0][0] as (event: WsAdapterEvent) => void)({
        type: "stateChanged",
        snapshot: { state: hostFinal, legalResult: { actions: [], autoPassRecommended: false }, seq: 3 },
        events: [],
        serverRevision: 2,
      });
      // The terminal commit settles one way or the other: committed, or reported unavailable.
      await vi.waitFor(() => expect(events.some((event) =>
        event.type === "terminalResult" || event.type === "terminalUnavailable")).toBe(true));
      await flushPromises(20);
      return { adapter, emitConnection, events, playerToken: setup!.playerToken, guestFinal };
    }

    it("commits a terminal Concede over a suspended guest and hands it over on a refused retired-session reconnect", async () => {
      const { adapter, emitConnection, events, playerToken, guestFinal } = await nativeTerminalOverSuspendedGuest();
      const host = adapter as unknown as {
        terminalResult: { revision: number } | null;
        nativeBridge: { clients: Map<number, unknown>; latestViews: Map<number, { revision: number }> };
      };

      // The host terminal is committed even though the suspended seat never reported revision 2.
      expect(events).not.toContainEqual(expect.objectContaining({ type: "terminalUnavailable" }));
      expect(host.terminalResult?.revision).toBe(2);
      expect(events).toContainEqual(expect.objectContaining({ type: "terminalResult" }));
      expect(host.nativeBridge.clients.has(1)).toBe(false);
      expect(host.nativeBridge.latestViews.get(1)?.revision).toBe(2);

      // The returning seat is handed its recipient-bound Full final view without
      // a loopback attachment, which the retired session would refuse.
      const attachments = nativeWebSocketMocks.initializePregame.mock.calls.length;
      const reconnect = await joinGuest(emitConnection, { type: "reconnect", playerToken });
      await vi.waitFor(async () => {
        expect(await reconnect.getSentMessages()).toContainEqual(expect.objectContaining({ type: "terminal_result" }));
      });
      const frames = await reconnect.getSentMessages() as P2PMessage[];
      const ack = frames.find((message): message is Extract<P2PMessage, { type: "reconnect_ack" }> =>
        message.type === "reconnect_ack");
      const terminal = frames.find((message): message is Extract<P2PMessage, { type: "terminal_result" }> =>
        message.type === "terminal_result");
      expect(ack?.revision).toBe(2);
      expect(ack?.state).toEqual(guestFinal);
      expect(terminal?.result.recipient).toBe(1);
      expect(terminal?.result.finalStateCommitment).toBe(await p2pFinalStateCommitment(guestFinal));
      expect(frames.findIndex((m) => m.type === "reconnect_ack"))
        .toBeLessThan(frames.findIndex((m) => m.type === "terminal_result"));
      expect(nativeWebSocketMocks.initializePregame.mock.calls.length).toBe(attachments);
      expect(frames.some((message) => message.type === "reconnect_rejected")).toBe(false);
      await vi.waitFor(() => expect(nativeTerminalMocks.acknowledge).toHaveBeenCalledTimes(2));
      adapter.dispose();
    });

    it("retains a suspended seat's final view only once the terminal commit succeeds", async () => {
      const { adapter, events } = await nativeTerminalOverSuspendedGuest({ commitUnavailable: true });
      const host = adapter as unknown as {
        terminalResult: unknown;
        nativeBridge: {
          latestViews: Map<number, { revision: number }>;
          retainedTerminalView: (playerId: number) => unknown;
        };
      };

      expect(events).toContainEqual(expect.objectContaining({ type: "terminalUnavailable" }));
      expect(host.terminalResult).toBeNull();
      // The suspended seat still holds the live view it last received: nothing
      // that never committed is handed to it as its terminal.
      expect(host.nativeBridge.latestViews.get(1)?.revision).toBe(1);
      expect(host.nativeBridge.retainedTerminalView(1)).toBeNull();
      adapter.dispose();
    });

    it("never forwards a malformed guest frame to the server", async () => {
      const { adapter, guest } = await nativeHostWithGuest();

      for (const seq of [-1, 1.5, 2 ** 32, Number.NaN, "7", null]) {
        await guest.simulateData({ type: "contest_click", contest: 9, seq } as never);
      }
      await guest.simulateData({ type: "contest_click", contest: 1.5, seq: 1 } as never);

      expect(nativeWebSocketMocks.submitContestClick).not.toHaveBeenCalled();
      adapter.dispose();
    });
  });
});

describe("P2P takeback transport", () => {
  type Frame = P2PMessage;
  const typesOf = (frames: unknown[]) => (frames as Frame[]).map((frame) => frame.type);
  const ordered = (frames: unknown[], kinds: string[]) => typesOf(frames).filter((type) => kinds.includes(type));
  const framesAfter = async (conn: FakeDataConnection, mark: number) =>
    (await conn.getSentMessages()).slice(mark) as Frame[];
  const markOf = async (conn: FakeDataConnection) => {
    await flushPromises(20);
    return (await conn.getSentMessages()).length;
  };
  const playerToken = async (conn: FakeDataConnection) =>
    ((await conn.getSentMessages()).find((m) => (m as Frame).type === "game_setup") as Extract<Frame, { type: "game_setup" }>)
      .playerToken;
  type HostInternals = {
    eliminatedSeats: Set<number>;
    disconnectedSeats: Map<number, unknown>;
    gameRunState: string;
    kickedTokens: Set<string>;
    nativeBridge: { isGuestAttached: (playerId: number) => boolean };
  };
  const internals = (adapter: P2PHostAdapter) => adapter as unknown as HostInternals;
  const savedEliminated = () =>
    (persistenceMocks.saveP2PHostSession.mock.calls as unknown as Array<[string, { eliminatedSeats: number[] }]>)
      .map(([, session]) => session.eliminatedSeats);
  const lastSavedEliminated = () => savedEliminated().slice(-1)[0];
  const choicesFor = (events: P2PAdapterEvent[], playerId: number) =>
    events.filter((event) => event.type === "opponentDisconnectedWithChoice" && event.playerId === playerId).length;
  const concede = (playerId: number) => ({ type: "Concede", data: { player_id: playerId } });
  // Lightning Bolt: "Lightning Bolt deals 3 damage to any target." A seat it took to 0
  // life lost by state-based action (CR 704.5a) and is in `eliminated_players`.
  const boardWith = (eliminated: number[], waitingOn = 0) => mockGetState.mockResolvedValue({
    players: [],
    objects: {},
    eliminated_players: eliminated,
    waiting_for: { type: "Priority", data: { player: waitingOn } },
    priority_player: waitingOn,
  });

  async function browserTable(persistence?: { gameId: string; roomCode: string }) {
    const { adapter, emitConnection } = makeHost(3, 5_000, undefined, persistence);
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    const p1 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Plains"], sideboard: [] } },
      displayName: "Guest One",
    });
    const p2 = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Island"], sideboard: [] } },
      displayName: "Guest Two",
    });
    await adapter.initializeGame();
    await flushPromises(20);
    return { adapter, emitConnection, events, p1, p2 };
  }

  async function openVote(adapter: P2PHostAdapter, events: P2PAdapterEvent[], requester = 0, voters = [1, 2]) {
    mocks.requestTakeback.mockResolvedValueOnce({ status: "requested", requester, voters });
    adapter.sendRequestTakeback();
    await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({ type: "takebackRequested", requester })));
  }

  it("B1: routes a guest's request to the browser authority and announces the vote to every seat", async () => {
    const t = await browserTable();
    const marks = [t.p1.sent.length, t.p2.sent.length] as const;
    mocks.requestTakeback.mockResolvedValueOnce({ status: "requested", requester: 1, voters: [0, 2] });
    await t.p1.simulateData({ type: "request_takeback" });
    const announced = { type: "takebackRequested", requester: 1, requesterName: "Guest One", voters: [0, 2] };
    await vi.waitFor(() => expect(t.events).toContainEqual(announced));
    expect(mocks.requestTakeback).toHaveBeenCalledWith(1, []);
    for (const [conn, mark] of [[t.p1, marks[0]], [t.p2, marks[1]]] as const) {
      expect(await framesAfter(conn, mark)).toContainEqual(expect.objectContaining({
        type: "takeback_requested",
        requester: 1,
        requesterName: "Guest One",
        voters: [0, 2],
      }));
    }

    const stranger = new FakeOpenableConnection();
    t.emitConnection(stranger as unknown as DataConnection);
    stranger.fireOpen();
    await stranger.simulateData({ type: "request_takeback" });
    await flushPromises(20);
    expect(mocks.requestTakeback).toHaveBeenCalledTimes(1);

    t.adapter.sendRequestTakeback();
    await vi.waitFor(() => expect(mocks.requestTakeback).toHaveBeenLastCalledWith(0, []));

    const { peer } = createFakePeer();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      new FakeDataConnection() as unknown as DataConnection,
    );
    expect(supportsTakeback(t.adapter)).toBe(true);
    expect(supportsTakeback(guest)).toBe(true);
    expect(supportsTurnRewind(t.adapter)).toBe(false);
    expect(supportsTurnRewind(guest)).toBe(false);
    t.adapter.dispose();
  });

  it("B2: an approval reaches every seat after the restored state", async () => {
    const t = await browserTable();
    const marks = [t.p1.sent.length, t.p2.sent.length] as const;
    const hostMark = t.events.length;
    mocks.respondTakeback.mockResolvedValueOnce({ status: "resolved", resolution: "approved", resolvedBy: 2 });
    await t.p2.simulateData({ type: "respond_takeback", approve: true });
    await vi.waitFor(() => expect(t.events).toContainEqual({ type: "takebackResolved", resolution: "approved", resolvedBy: 2 }));
    expect(mocks.respondTakeback).toHaveBeenCalledWith(2, true, []);
    for (const [conn, mark] of [[t.p1, marks[0]], [t.p2, marks[1]]] as const) {
      const frames = await framesAfter(conn, mark);
      expect(ordered(frames, ["state_update", "takeback_resolved"])).toEqual(["state_update", "takeback_resolved"]);
      expect(frames).toContainEqual(expect.objectContaining({ type: "takeback_resolved", resolution: "approved", resolvedBy: 2 }));
    }
    expect(ordered(t.events.slice(hostMark), ["stateChanged", "takebackResolved"])).toEqual(["stateChanged", "takebackResolved"]);

    await t.p2.simulateData({ type: "respond_takeback", approve: "yes" } as never);
    await flushPromises(20);
    expect(mocks.respondTakeback).toHaveBeenCalledTimes(1);
    t.adapter.dispose();
  });

  it("B2b: an approval still reaches the guests when the terminal close cannot read the final state", async () => {
    const t = await browserTable();
    const mark = t.p1.sent.length;
    const hostMark = t.events.length;
    // The host publication reads first; the terminal close's read is the second.
    const original = mocks.getSnapshot.getMockImplementation()!;
    let closeReadFailed = false;
    mocks.getSnapshot.mockImplementationOnce(original).mockImplementationOnce(async () => {
      closeReadFailed = true;
      throw new Error("terminal close read failed");
    });
    mocks.respondTakeback.mockResolvedValueOnce({ status: "resolved", resolution: "approved", resolvedBy: 1 });
    await t.p1.simulateData({ type: "respond_takeback", approve: true });
    await vi.waitFor(() => expect(t.events.slice(hostMark)).toContainEqual(expect.objectContaining({ type: "terminalUnavailable" })));
    await flushPromises(20);
    expect(closeReadFailed).toBe(true);
    const frames = await framesAfter(t.p1, mark);
    expect(ordered(frames, ["state_update", "takeback_resolved"])).toEqual(["state_update", "takeback_resolved"]);
    expect(frames).toContainEqual(expect.objectContaining({ type: "takeback_resolved", resolution: "approved", resolvedBy: 1 }));
    t.adapter.dispose();
  });

  async function aiTable() {
    const { adapter, emitConnection } = makeHost(3);
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    await adapter.initialize();
    const seatState = (adapter as unknown as { pregameSeatState: Record<string, unknown> }).pregameSeatState;
    const aiKind = { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } };
    mocks.applySeatMutation.mockResolvedValueOnce({
      state: { ...seatState, seats: [{ type: "HostHuman" }, aiKind, { type: "WaitingHuman" }], tokens: ["host", "", ""] },
      delta: {
        mutatedSeats: [1],
        invalidatedTokens: [],
        removedAi: [],
        newAi: [[1, "Medium", { main_deck: [], sideboard: [], commander: [] }]],
        renumbering: null,
        nowStarted: false,
      },
    } as never);
    await adapter.applySeatMutation({ type: "SetKind", data: { seatIndex: 1, kind: aiKind } } as never);
    const guest = await joinGuest(emitConnection, {
      type: "guest_deck",
      deckData: { player: { main_deck: ["Island"], sideboard: [] } },
      displayName: "Guest Two",
    });
    await adapter.initializeGame();
    await flushPromises(20);
    return { adapter, events, guest };
  }

  it.each(["approved", "declined", "cancelled"] as const)(
    "B3: the AI seat holding priority acts again after a %s vote",
    async (resolution) => {
      const t = await aiTable();
      boardWith([], 1);
      await openVote(t.adapter, t.events);
      expect(mockGetAiActionProposal).not.toHaveBeenCalled();
      const mark = t.guest.sent.length;
      if (resolution === "cancelled") {
        mocks.cancelTakeback.mockResolvedValueOnce({ status: "resolved", resolution, resolvedBy: 0 });
        t.adapter.sendCancelTakeback();
      } else {
        mocks.respondTakeback.mockResolvedValueOnce({ status: "resolved", resolution, resolvedBy: 2 });
        await t.guest.simulateData({ type: "respond_takeback", approve: resolution === "approved" });
      }
      await vi.waitFor(() => expect(mockGetAiActionProposal).toHaveBeenCalledWith("Medium", 1));
      const frames = await framesAfter(t.guest, mark);
      expect(frames).toContainEqual(expect.objectContaining({ type: "takeback_resolved", resolution }));
      if (resolution !== "approved") expect(typesOf(frames)).not.toContain("state_update");
      t.adapter.dispose();
    },
  );

  it("B4: the engine's refusal reaches only the seat that asked", async () => {
    const t = await browserTable();
    const p2Mark = t.p2.sent.length;
    const refusal = "Only the players asked to approve this takeback may respond";
    mocks.respondTakeback.mockResolvedValueOnce({ status: "rejected", reason: refusal });
    await t.p1.simulateData({ type: "respond_takeback", approve: true });
    await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(
      expect.objectContaining({ type: "request_rejected", reason: refusal }),
    ));
    expect(mocks.respondTakeback).toHaveBeenCalledWith(1, true, []);
    expect(typesOf(await framesAfter(t.p2, p2Mark))).not.toContain("request_rejected");

    mocks.cancelTakeback.mockResolvedValueOnce({ status: "rejected", reason: "There is no pending takeback request" });
    t.adapter.sendCancelTakeback();
    await vi.waitFor(() => expect(t.events).toContainEqual({ type: "requestRejected", reason: "There is no pending takeback request" }));

    mocks.cancelTakeback.mockResolvedValueOnce({ status: "resolved", resolution: "cancelled", resolvedBy: 1 });
    await t.p1.simulateData({ type: "cancel_takeback" });
    for (const conn of [t.p1, t.p2]) {
      await vi.waitFor(async () => expect(await conn.getSentMessages()).toContainEqual(
        expect.objectContaining({ type: "takeback_resolved", resolution: "cancelled", resolvedBy: 1 }),
      ));
    }
    expect(mocks.cancelTakeback).toHaveBeenLastCalledWith(1);
    t.adapter.dispose();
  });

  it("B5: a concession's withdrawal reaches every seat before the concession's state", async () => {
    const t = await browserTable();
    const p1Mark = t.p1.sent.length;
    const hostMark = t.events.length;
    mockSubmitAction.mockResolvedValueOnce({ events: [], takeback: { resolution: "withdrawn", resolvedBy: 2 } } as never);
    await t.p2.simulateData({ type: "concede" });
    await vi.waitFor(async () => expect(typesOf(await framesAfter(t.p1, p1Mark))).toContain("player_conceded"));
    expect(mockSubmitAction).toHaveBeenCalledWith(concede(2), 2);
    const frames = await framesAfter(t.p1, p1Mark);
    expect(ordered(frames, ["takeback_resolved", "state_update", "player_conceded"]))
      .toEqual(["takeback_resolved", "state_update", "player_conceded"]);
    expect(frames).toContainEqual(expect.objectContaining({ type: "takeback_resolved", resolution: "withdrawn", resolvedBy: 2 }));
    expect(ordered(t.events.slice(hostMark), ["takebackResolved", "stateChanged"])).toEqual(["takebackResolved", "stateChanged"]);
    t.adapter.dispose();
  });

  it("B6: a dropped state-based loser's concession that approves the vote brings the seat back on grace", async () => {
    const t = await browserTable({ gameId: "takeback-restore", roomCode: "ABCDE" });
    boardWith([1]);
    t.p1.simulateClose();
    expect(choicesFor(t.events, 1)).toBe(1);
    // The approval restores the board from before the Bolt.
    boardWith([]);
    mockSubmitAction.mockResolvedValueOnce({ events: [], takeback: { resolution: "approved", resolvedBy: 1 } } as never);
    const mark = await markOf(t.p2);
    const saveMark = savedEliminated().length;
    await t.adapter.concedeDisconnected(1);
    await flushPromises(20);
    expect(mockSubmitAction).toHaveBeenCalledWith(concede(1), 1);
    const frames = await framesAfter(t.p2, mark);
    expect(ordered(frames, ["state_update", "player_disconnected", "game_paused", "takeback_resolved"]))
      .toEqual(["state_update", "player_disconnected", "game_paused", "takeback_resolved"]);
    expect(frames).toContainEqual(expect.objectContaining({ type: "player_disconnected", playerId: 1 }));
    expect(frames).toContainEqual(expect.objectContaining({ type: "takeback_resolved", resolution: "approved", resolvedBy: 1 }));
    const host = internals(t.adapter);
    expect(host.eliminatedSeats.has(1)).toBe(false);
    expect(host.disconnectedSeats.has(1)).toBe(true);
    expect(host.gameRunState).toBe("paused-disconnect");
    expect(choicesFor(t.events, 1)).toBe(2);
    const saves = savedEliminated().slice(saveMark);
    expect(saves.some((eliminated) => eliminated.includes(1))).toBe(true);
    expect(saves[saves.length - 1]).not.toContain(1);
    t.adapter.dispose();
  });

  it.each(["continue without", "kick"] as const)(
    "B7: an approval reopens a state-based loser the host closed by %s",
    async (closedBy) => {
      const t = await browserTable({ gameId: "takeback-restore", roomCode: "ABCDE" });
      boardWith([1]);
      const token = await playerToken(t.p1);
      t.p1.simulateClose();
      if (closedBy === "kick") await t.adapter.kickPlayer(1);
      else await t.adapter.concedeDisconnected(1);
      expect(mockSubmitAction).toHaveBeenCalledWith(concede(1), 1);
      const host = internals(t.adapter);
      if (closedBy === "kick") expect(host.kickedTokens.has(token)).toBe(true);
      expect(host.eliminatedSeats.has(1)).toBe(true);
      expect(lastSavedEliminated()).toContain(1);
      const refusedReason = closedBy === "kick" ? "Player kicked" : "No grace window active for this seat";
      const early = await joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
      await flushPromises(20);
      expect(await early.getSentMessages()).toContainEqual(expect.objectContaining({ type: "reconnect_rejected", reason: refusedReason }));

      await openVote(t.adapter, t.events);
      boardWith([]);
      mocks.respondTakeback.mockResolvedValueOnce({ status: "resolved", resolution: "approved", resolvedBy: 2 });
      const mark = t.p2.sent.length;
      const choices = choicesFor(t.events, 1);
      await t.p2.simulateData({ type: "respond_takeback", approve: true });
      await vi.waitFor(() => expect(t.events).toContainEqual({ type: "takebackResolved", resolution: "approved", resolvedBy: 2 }));
      expect(host.eliminatedSeats.has(1)).toBe(false);
      expect(host.disconnectedSeats.has(1)).toBe(true);
      expect(host.gameRunState).toBe("paused-disconnect");
      expect(ordered(await framesAfter(t.p2, mark), ["player_disconnected", "game_paused", "takeback_resolved"]))
        .toEqual(["player_disconnected", "game_paused", "takeback_resolved"]);
      expect(choicesFor(t.events, 1)).toBe(choices + 1);
      expect(lastSavedEliminated()).not.toContain(1);

      const back = await joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
      await flushPromises(20);
      if (closedBy === "kick") {
        expect(await back.getSentMessages()).toContainEqual(expect.objectContaining({ type: "reconnect_rejected", reason: "Player kicked" }));
        const concessions = mockSubmitAction.mock.calls.filter(([action]) => JSON.stringify(action) === JSON.stringify(concede(1))).length;
        await t.adapter.concedeDisconnected(1);
        expect(mockSubmitAction.mock.calls.filter(([action]) => JSON.stringify(action) === JSON.stringify(concede(1))))
          .toHaveLength(concessions + 1);
      } else {
        await vi.waitFor(async () => expect(typesOf(await back.getSentMessages())).toContain("reconnect_ack"));
      }
      t.adapter.dispose();
    },
  );

  it.each([
    ["Tournament", 1],
    ["Off", 0],
  ] as const)("B7b: an approval that brings back a departed guest releases its key in the engine (%s)", async (mode, releases) => {
    const t = await browserTable();
    const board = (eliminated: number[]) => mockGetState.mockResolvedValue({
      ...remoteState("board"),
      eliminated_players: eliminated,
      loop_detection: { type: mode },
      loop_keys_held: { 1: "AllTurns" },
    });
    board([1]);
    t.p1.simulateClose();
    await t.adapter.concedeDisconnected(1);
    expect(internals(t.adapter).eliminatedSeats.has(1)).toBe(true);

    await openVote(t.adapter, t.events);
    board([]);
    mockSubmitAction.mockClear();
    mocks.respondTakeback.mockResolvedValueOnce({ status: "resolved", resolution: "approved", resolvedBy: 2 });
    await t.p2.simulateData({ type: "respond_takeback", approve: true });
    await vi.waitFor(() => expect(t.events).toContainEqual({ type: "takebackResolved", resolution: "approved", resolvedBy: 2 }));
    await flushPromises(20);

    expect(internals(t.adapter).disconnectedSeats.has(1)).toBe(true);
    expect(mockSubmitAction.mock.calls.filter(([action]) => (action as GameAction).type === "SetLoopRecordingKey")).toEqual(
      Array.from({ length: releases }, () => [{ type: "SetLoopRecordingKey", data: { key: "Released" } }, 1]),
    );
    t.adapter.dispose();
  });

  it.each([
    [{ requester: 0, voters: [1, 2] }, ["reconnect_ack", "takeback_requested"]],
    [null, ["reconnect_ack"]],
  ] as const)(
    "B8: a reconnecting guest is told of the open vote %o after its ack",
    async (vote, expected) => {
      const t = await browserTable();
      const token = await playerToken(t.p1);
      t.p1.simulateClose();
      mocks.pendingTakeback.mockResolvedValueOnce(vote === null ? null : { requester: vote.requester, voters: [...vote.voters] });
      const back = await joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
      await vi.waitFor(async () => expect(typesOf(await back.getSentMessages())).toContain("reconnect_ack"));
      await flushPromises(20);
      const frames = await back.getSentMessages();
      expect(ordered(frames, ["reconnect_ack", "takeback_requested"])).toEqual(expected);
      if (vote !== null) {
        expect(frames).toContainEqual(expect.objectContaining({
          type: "takeback_requested", requester: 0, requesterName: "Host", voters: [1, 2],
        }));
      }
      t.adapter.dispose();
    },
  );

  it("B9: a seat out of the game still reaches the authority", async () => {
    const t = await browserTable();
    await t.adapter.sendConcede();
    expect(internals(t.adapter).eliminatedSeats.has(0)).toBe(true);
    const reason = "There is no previous action of yours to take back";
    mocks.requestTakeback.mockResolvedValueOnce({ status: "rejected", reason });
    t.adapter.sendRequestTakeback();
    await vi.waitFor(() => expect(t.events).toContainEqual({ type: "requestRejected", reason }));
    expect(mocks.requestTakeback).toHaveBeenCalledWith(0, []);
    t.adapter.dispose();
  });

  it("B10: a live state-based loser can still concede after an approval that leaves it out", async () => {
    const t = await browserTable();
    boardWith([2]);
    await openVote(t.adapter, t.events, 1, [0, 2]);
    mocks.respondTakeback.mockResolvedValueOnce({ status: "resolved", resolution: "approved", resolvedBy: 0 });
    t.adapter.sendRespondTakeback(true);
    await vi.waitFor(() => expect(t.events).toContainEqual({ type: "takebackResolved", resolution: "approved", resolvedBy: 0 }));
    expect(mocks.respondTakeback).toHaveBeenCalledWith(0, true, []);
    const mark = t.p2.sent.length;
    await t.p2.simulateData({ type: "action", senderPlayerId: 2, action: concede(2) as GameAction });
    await vi.waitFor(() => expect(mockSubmitAction).toHaveBeenCalledWith(concede(2), 2));
    expect(await framesAfter(t.p2, mark)).not.toContainEqual(
      expect.objectContaining({ type: "action_failed", message: "Player has conceded and can no longer act" }),
    );
    t.adapter.dispose();
  });

  it("B11: a dropped state-based loser keeps its grace after an approval that leaves it out", async () => {
    const t = await browserTable();
    boardWith([2]);
    const token = await playerToken(t.p2);
    t.p2.simulateClose();
    await openVote(t.adapter, t.events, 1, [0, 2]);
    mocks.respondTakeback.mockResolvedValueOnce({ status: "resolved", resolution: "approved", resolvedBy: 0 });
    const p1Mark = t.p1.sent.length;
    const hostMark = t.events.length;
    t.adapter.sendRespondTakeback(true);
    await vi.waitFor(async () => expect(await framesAfter(t.p1, p1Mark)).toContainEqual(
      expect.objectContaining({ type: "takeback_resolved", resolution: "approved", resolvedBy: 0 }),
    ));
    await flushPromises(20);
    const host = internals(t.adapter);
    expect(host.disconnectedSeats.has(2)).toBe(true);
    expect(host.gameRunState).toBe("paused-disconnect");
    expect(typesOf(await framesAfter(t.p1, p1Mark))).not.toContain("game_resumed");
    expect(t.events.slice(hostMark).map((event) => event.type)).not.toContain("gameResumed");
    const back = await joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
    await vi.waitFor(async () => expect(typesOf(await back.getSentMessages())).toContain("reconnect_ack"));
    t.adapter.dispose();
  });

  it.each(["cancel", "concession"] as const)(
    "B12: a %s that ends the vote during a reconnect replay reaches the guest after the replay",
    async (leg) => {
      const t = await browserTable();
      await openVote(t.adapter, t.events);
      const token = await playerToken(t.p1);
      t.p1.simulateClose();
      const held = deferred<TakebackVote | null>();
      mocks.pendingTakeback.mockReturnValueOnce(held.promise);
      const back = await joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
      await vi.waitFor(() => expect(mocks.pendingTakeback).toHaveBeenCalled());
      const resolved = leg === "cancel"
        ? { resolution: "cancelled", resolvedBy: 0 } as const
        : { resolution: "withdrawn", resolvedBy: 2 } as const;
      let conceding: Promise<void> = Promise.resolve();
      if (leg === "cancel") {
        mocks.cancelTakeback.mockResolvedValueOnce({ status: "resolved", ...resolved });
        t.adapter.sendCancelTakeback();
        await vi.waitFor(() => expect(mocks.cancelTakeback).toHaveBeenCalledWith(0));
      } else {
        mockSubmitAction.mockResolvedValueOnce({ events: [], takeback: resolved } as never);
        // Settles only after the held replay: its withdrawal waits behind the reconnect.
        conceding = t.p2.simulateData({ type: "concede" });
        await vi.waitFor(() => expect(mockSubmitAction).toHaveBeenCalledWith(concede(2), 2));
      }
      await flushPromises(20);
      held.resolve({ requester: 0, voters: [1, 2] });
      await conceding;
      await vi.waitFor(() => expect(t.events).toContainEqual({ type: "takebackResolved", ...resolved }));
      await vi.waitFor(async () => expect(typesOf(await back.getSentMessages())).toContain("takeback_resolved"));
      const frames = await back.getSentMessages();
      expect(ordered(frames, ["reconnect_ack", "takeback_requested", "takeback_resolved"]))
        .toEqual(["reconnect_ack", "takeback_requested", "takeback_resolved"]);
      expect(frames).toContainEqual(expect.objectContaining({ type: "takeback_resolved", ...resolved }));
      t.adapter.dispose();
    },
  );

  async function nativeTable(correlated = false) {
    nativeWebSocketMocks.real = true;
    const { adapter, emitConnection } = makeNativeHost(3, { gameId: "native-takeback", roomCode: "ABCDE" });
    const events: P2PAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    const fullKey = { game_code: "TAKEBACK", generation: 1 };
    const hello = (socket: AuditSocket) =>
      socket.frame("ServerHello", {
        server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full",
        ...(correlated ? { command_correlation: "CommandIdV1" } : {}),
      });
    const attach = async (pid: number) => {
      await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(pid + 1));
      const socket = AuditSocket.sockets[pid];
      await flushPromises(20);
      hello(socket);
      await vi.waitFor(() => expect(socket.sent.length).toBeGreaterThan(0));
      socket.frame("SessionAttached", { game_code: "TAKEBACK", player_id: pid, player_token: `takeback-native-${pid}`, full_key: fullKey });
      for (const s of AuditSocket.sockets) s.frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
    };
    const init = adapter.initialize();
    await attach(0);
    await init;
    const joining1 = joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Plains"], sideboard: [] } }, displayName: "Guest One" });
    await attach(1);
    const p1 = await joining1;
    const joining2 = joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Island"], sideboard: [] } }, displayName: "Guest Two" });
    await attach(2);
    const p2 = await joining2;
    const start = adapter.initializeGame();
    await vi.waitFor(() => expect(AuditSocket.sockets[0].sent.some((m) => m.type === "SeatMutate")).toBe(true));
    for (const [pid, s] of AuditSocket.sockets.entries()) {
      s.frame("GameStarted", { state_revision: 1, state: remoteState("native takeback start"), your_player: pid, full_key: fullKey });
    }
    AuditSocket.sockets[0].frame("PlayerSlotsUpdate", { slots: [], full_key: fullKey });
    await start;
    await flushPromises(30);
    const reattachSeat = async (index: number, revision: number, state: GameState) => {
      await vi.waitFor(() => expect(AuditSocket.sockets).toHaveLength(index + 1));
      const reattached = AuditSocket.sockets[index];
      await flushPromises(20);
      hello(reattached);
      await vi.waitFor(() => expect(reattached.sent.length).toBeGreaterThan(0));
      reattached.frame("GameStarted", { state_revision: revision, state, your_player: 1, player_token: "takeback-native-1", full_key: fullKey });
      return reattached;
    };
    const live = () => AuditSocket.sockets.filter((s) => s.readyState === 1);
    const stateUpdate = (socket: AuditSocket, revision: number, state: GameState) =>
      socket.frame("StateUpdate", { state_revision: revision, state, events: [], full_key: fullKey });
    return { adapter, emitConnection, events, fullKey, p1, p2, reattachSeat, live, stateUpdate };
  }

  it.each([
    ["action", "StateUpdate"],
    ["action", "StateWithheld"],
    ["interaction", "StateUpdate"],
    ["interaction", "StateWithheld"],
  ] as const)("correlates native %s %s before its revision fan-out, never an ambient revision", async (submissionType, completion) => {
    const t = await nativeTable(true);
    try {
      const [host, submitting, peer] = AuditSocket.sockets;
      t.p1.sent.length = 0;
      t.p2.sent.length = 0;
      const sending = t.p1.simulateData(submissionType === "action"
        ? { type: "action", senderPlayerId: 1, requestId: 73, action: { type: "PassPriority" } }
        : { type: "interaction", senderPlayerId: 1, requestId: 73, submission: { interactionId: "interaction-1", response: { type: "choose", data: { choiceId: "a" } } } });
      const commandType = submissionType === "action" ? "Action" : "Interaction";
      await vi.waitFor(() => expect(submitting.sent.some((frame) => frame.type === commandType)).toBe(true));
      const command = submitting.sent.find((frame) => frame.type === commandType);
      if (typeof command?.command_id !== "number") throw new Error("Missing loopback command id");
      for (const socket of [host, submitting, peer]) t.stateUpdate(socket, 2, remoteState("ambient"));
      await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({ type: "state_update", revision: 2 })));
      expect(await t.p1.getSentMessages()).not.toContainEqual(expect.objectContaining({ requestId: 73 }));

      t.stateUpdate(host, 3, remoteState("answer"));
      t.stateUpdate(peer, 3, remoteState("answer"));
      submitting.frame(completion, completion === "StateUpdate"
        ? { state_revision: 3, state: remoteState("answer"), events: [], full_key: t.fullKey }
        : { state_revision: 3, withheld: { type: "StateUpdate" }, reason: "too large", full_key: t.fullKey },
      command.command_id);
      await sending;
      await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
        type: completion === "StateUpdate" ? "state_update" : "state_withheld", revision: 3, requestId: 73,
      })));
      expect(await t.p2.getSentMessages()).not.toContainEqual(expect.objectContaining({ requestId: 73 }));
    } finally {
      t.adapter.dispose();
    }
  });

  it.each(["StateUpdate", "StateWithheld"] as const)("recovers a native command after losing its reply and first recovery, ACKing only the later state (original %s)", async (completion) => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const conn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      createFakePeer().peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    let hostAdapter: P2PHostAdapter | undefined;
    try {
      const t = await nativeTable(true);
      hostAdapter = t.adapter;
      await guest.initialize();
      const setup = ((await t.p1.getSentMessages()) as P2PMessage[]).find((frame) => frame.type === "game_setup");
      expect(setup).toBeDefined();
      await conn.simulateData(setup);
      await guest.initializeGame();
      t.p1.stopAcking();
      t.p1.sent.length = 0;
      t.p2.sent.length = 0;
      const updates: P2PAdapterEvent[] = [];
      guest.onEvent((event) => updates.push(event));
      const pending = guest.submitAction({ type: "PassPriority" }, 1);
      const resolved = vi.fn();
      const rejected = vi.fn();
      void pending.then(resolved, rejected);
      const requestId = await lastRequestId(conn, "action");
      const request = ((await conn.getSentMessages()) as P2PMessage[]).find((frame) =>
        frame.type === "action" && frame.requestId === requestId);
      expect(request).toBeDefined();
      const firstSending = t.p1.simulateData(request);
      const [host, first, second] = AuditSocket.sockets;
      await vi.waitFor(() => expect(first.sent.some((frame) => frame.type === "Action")).toBe(true));
      const firstCommand = first.sent.find((frame) => frame.type === "Action");
      if (typeof firstCommand?.command_id !== "number") throw new Error("Missing first loopback command id");
      const firstEvents: GameEvent[] = [{ type: "PriorityPassed", data: { player_id: 2 } }];
      t.stateUpdate(host, 2, remoteState("first pass"));
      t.stateUpdate(second, 2, remoteState("first pass"));
      first.frame(completion, completion === "StateUpdate"
        ? { state_revision: 2, state: remoteState("first pass"), events: firstEvents, full_key: t.fullKey }
        : { state_revision: 2, withheld: { type: "StateUpdate" }, reason: "too large", full_key: t.fullKey },
      firstCommand.command_id);
      await firstSending;
      await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
        type: completion === "StateUpdate" ? "state_update" : "state_withheld", requestId,
        ...(completion === "StateUpdate" ? { events: firstEvents } : {}),
      })));
      // Drop A's original reply and the first sweep recovery as undecodable.
      t.p1.sent.length = 0;
      await vi.advanceTimersByTimeAsync(5_000);
      expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
        type: completion === "StateUpdate" ? "state_update" : "state_withheld", requestId,
      }));
      await conn.simulateData(new Uint8Array([0x00]));
      t.p1.sent.length = 0;
      expect(resolved).not.toHaveBeenCalled();
      const secondSending = t.p2.simulateData({
        type: "action", senderPlayerId: 2, requestId: 42, action: { type: "PassPriority" },
      });
      await vi.waitFor(() => expect(second.sent.some((frame) => frame.type === "Action")).toBe(true));
      const secondCommand = second.sent.find((frame) => frame.type === "Action");
      if (typeof secondCommand?.command_id !== "number") throw new Error("Missing second loopback command id");
      const secondEvents: GameEvent[] = [{ type: "PriorityPassed", data: { player_id: 0 } }];
      const logEntries = [debugLogEntry("second pass")];
      const nextState: GameState = {
        ...remoteState("second pass"),
        waiting_for: digChoiceFixture as WaitingFor,
      };
      for (const socket of [host, first, second]) {
        socket.frame("StateUpdate", {
          state_revision: 3, state: nextState, events: secondEvents,
          log_entries: logEntries, full_key: t.fullKey,
        }, socket === second ? secondCommand.command_id : undefined);
      }
      await secondSending;
      await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "state_update", revision: 3, events: secondEvents,
      })));
      const later = ((await t.p1.getSentMessages()) as P2PMessage[])
        .filter((frame) => frame.type === "state_update");
      expect(later).toHaveLength(1);
      // Drop any separate recovery no-op at the reviewed head.
      for (const frame of later) await conn.simulateData(frame);
      const acks = ((await conn.getSentMessages()) as P2PMessage[]).filter((frame) =>
        frame.type === "state_ack" && frame.revision === 3);
      expect(acks).toHaveLength(1);
      for (const ack of acks) await t.p1.simulateData(ack);
      for (const frame of later) await conn.simulateData(frame);
      await vi.waitFor(() => expect(resolved).toHaveBeenCalledOnce());
      expect(resolved).toHaveBeenCalledWith({ events: [], log_entries: [], delivery: "advanced" });
      expect(rejected).not.toHaveBeenCalled();
      expect(updates.filter((event) => event.type === "stateChanged")).toEqual([
        expect.objectContaining({ events: secondEvents, logEntries }),
      ]);
      expect(await t.p2.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "state_update", requestId: 42, events: secondEvents, logEntries,
      }));
      t.p1.sent.length = 0;
      await vi.advanceTimersByTimeAsync(5_000);
      expect(((await t.p1.getSentMessages()) as P2PMessage[])
        .filter((frame) => frame.type === "state_update" || frame.type === "state_withheld")).toEqual([]);
      expect(resolved).toHaveBeenCalledOnce();
      expect(rejected).not.toHaveBeenCalled();
      expect(await guest.getState()).toEqual(nextState);
    } finally {
      guest.dispose();
      hostAdapter?.dispose();
      vi.useRealTimers();
    }
  });

  it.each([
    ["action", "StateUpdate"],
    ["action", "StateWithheld"],
    ["interaction", "StateUpdate"],
    ["interaction", "StateWithheld"],
  ] as const)("settles a stale native %s %s immediately without replacing the guest's newer board", async (submissionType, completion) => {
    const t = await nativeTable(true);
    const conn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      createFakePeer().peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    try {
      await guest.initialize();
      const setup = (await t.p1.getSentMessages()).find((frame) => (frame as P2PMessage).type === "game_setup");
      expect(setup).toBeDefined();
      await conn.simulateData(setup);
      await guest.initializeGame();
      t.p1.sent.length = 0;
      t.p2.sent.length = 0;

      const submission: InteractionSubmission = {
        interactionId: "interaction-1" as InteractionId,
        response: { type: "choose", data: { choiceId: "a" as InteractionChoiceId } },
      };
      const pending = submissionType === "action"
        ? guest.submitAction({ type: "PassPriority" }, 1)
        : guest.submitInteraction(submission, 1);
      const resolved = vi.fn();
      const rejected = vi.fn();
      void pending.then(resolved, rejected);
      const requestId = await lastRequestId(conn, submissionType);
      const request = ((await conn.getSentMessages()) as P2PMessage[]).find((frame) =>
        frame.type === submissionType && frame.requestId === requestId);
      expect(request).toBeDefined();
      const sending = t.p1.simulateData(request);
      const submitting = AuditSocket.sockets[1];
      const commandType = submissionType === "action" ? "Action" : "Interaction";
      await vi.waitFor(() => expect(submitting.sent.some((frame) => frame.type === commandType)).toBe(true));
      const command = submitting.sent.find((frame) => frame.type === commandType);
      if (typeof command?.command_id !== "number") throw new Error("Missing loopback command id");

      // A resync overtakes the command's reply and is already acknowledged.
      for (const socket of AuditSocket.sockets) t.stateUpdate(socket, 5, remoteState("newer board"));
      await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "state_update", revision: 5,
      })));
      for (const frame of await t.p1.getSentMessages()) await conn.simulateData(frame);
      const acks = ((await conn.getSentMessages()) as P2PMessage[]).filter((frame) =>
        frame.type === "state_ack" && frame.revision === 5);
      expect(acks).toHaveLength(1);
      for (const ack of acks) await t.p1.simulateData(ack);
      expect(resolved).not.toHaveBeenCalled();
      expect(rejected).not.toHaveBeenCalled();
      t.p1.sent.length = 0;
      t.p2.sent.length = 0;

      submitting.frame(completion, completion === "StateUpdate"
        ? { state_revision: 4, state: remoteState("stale board"), events: [], full_key: t.fullKey }
        : { state_revision: 4, withheld: { type: "StateUpdate" }, reason: "too large", full_key: t.fullKey },
      command.command_id);
      await sending;
      const frames = await t.p1.getSentMessages();
      // An ordinary command keeps `main`'s contract: a stale reply that cannot
      // fan out is answered with `action_noop`. Only a saying interaction is
      // answered as recovery (see the saying-lane overlap tests).
      expect(frames).toEqual([expect.objectContaining({ type: "action_noop", requestId })]);
      expect(await t.p2.getSentMessages()).not.toContainEqual(expect.objectContaining({ requestId }));
      for (const frame of frames) await conn.simulateData(frame);
      await vi.waitFor(() => expect(resolved).toHaveBeenCalledExactlyOnceWith({ events: [], log_entries: [], delivery: "no-op" }));
      expect(rejected).not.toHaveBeenCalled();
      expect((await guest.getSnapshot()).state).toEqual(remoteState("newer board"));
    } finally {
      guest.dispose();
      t.adapter.dispose();
    }
  });

  it("echoes a native no-op only to the submitting peer", async () => {
    const t = await nativeTable(true);
    try {
      const submitting = AuditSocket.sockets[1];
      const sending = t.p1.simulateData({ type: "action", senderPlayerId: 1, requestId: 74, action: { type: "PassPriority" } });
      await vi.waitFor(() => expect(submitting.sent.some((frame) => frame.type === "Action")).toBe(true));
      const command = submitting.sent.find((frame) => frame.type === "Action");
      if (typeof command?.command_id !== "number") throw new Error("Missing loopback command id");
      submitting.frame("ActionNoOp", { full_key: t.fullKey }, command.command_id);
      await sending;
      expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({ type: "action_noop", requestId: 74 }));
      expect(await t.p2.getSentMessages()).not.toContainEqual(expect.objectContaining({ requestId: 74 }));
    } finally {
      t.adapter.dispose();
    }
  });

  it.each(["delivered", "withheld", "overtaken"] as const)(
    "binds a guest's raw saying completion to its native state publication preserving delivery (%s)",
    async (mode) => {
      const t = await nativeTable(true);
      const conn = new FakeDataConnection();
      const guest = new P2PGuestAdapter(
        { player: { main_deck: [], sideboard: [] } },
        createFakePeer().peer as unknown as Peer,
        "host-peer",
        conn as unknown as DataConnection,
      );
      try {
        await guest.initialize();
        const setup = (await t.p1.getSentMessages()).find((frame) => (frame as P2PMessage).type === "game_setup");
        expect(setup).toBeDefined();
        await conn.simulateData(setup);
        await guest.initializeGame();
        t.p1.stopAcking();
        for (const frame of (await conn.getSentMessages()) as P2PMessage[]) {
          if (frame.type === "state_ack") await t.p1.simulateData(frame);
        }
        conn.sent.length = 0;
        t.p1.sent.length = 0;
        t.p2.sent.length = 0;

        const guestEvents: P2PAdapterEvent[] = [];
        guest.onEvent((event) => guestEvents.push(event));

        const saying: GameAction = {
          type: "SayPhrase",
          data: { payment: 7, seq: 1, at_ms: 100, report: "Saying" },
        };
        const sayingResolved = vi.fn();
        const sayingRejected = vi.fn();
        let boardAtSayingSettlement: GameState | null = null;
        void guest.submitAction(saying, 1).then(async (result) => {
          boardAtSayingSettlement = await guest.getState();
          sayingResolved(result);
        }, sayingRejected);
        // The guest's ordinary command is waiting alongside the saying: both
        // frames are sent, and the host takes them in order on the seat's
        // serialized ingress.
        const ordinaryResolved = vi.fn();
        const ordinaryRejected = vi.fn();
        void guest.submitAction({ type: "PassPriority" }, 1).then(ordinaryResolved, ordinaryRejected);
        const requestId = await lastRequestId(conn, "action");
        const outbound = (await conn.getSentMessages()) as P2PMessage[];
        const sayingFrame = outbound.find((frame) => frame.type === "action" && frame.action.type === "SayPhrase");
        const ordinaryFrame = outbound.find((frame) => frame.type === "action" && frame.requestId === requestId);
        if (!sayingFrame || !ordinaryFrame) throw new Error("Missing the guest's outbound frames");

        const sendingSaying = t.p1.simulateData(sayingFrame);
        const sendingOrdinary = t.p1.simulateData(ordinaryFrame);
        const submitting = AuditSocket.sockets[1];
        const commands = () => submitting.sent.filter((frame) => frame.type === "Action");
        await vi.waitFor(() => expect(commands()).toHaveLength(1));
        const sayingCommand = commands()[0];
        if (typeof sayingCommand.command_id !== "number") throw new Error("Missing loopback command id");

        const saidEvent = { type: "PhraseSaid", data: { player: 1, phrase: "Toy Boat" } } as unknown as GameEvent;
        const saidLog = debugLogEntry("said-toy-boat");

        if (mode === "overtaken") {
          // A newer board arrives on every seat before the saying's stale
          // correlated reply lands on seat 1.
          for (const socket of AuditSocket.sockets) {
            t.stateUpdate(socket, 3, remoteState("newer-board"));
          }
          await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
            type: "state_update", revision: 3,
          })));
          for (const frame of await t.p1.getSentMessages()) await conn.simulateData(frame);
          for (const frame of (await conn.getSentMessages()) as P2PMessage[]) {
            if (frame.type === "state_ack" && frame.revision === 3) await t.p1.simulateData(frame);
          }
          t.p1.sent.length = 0;
          conn.sent.length = 0;
          guestEvents.length = 0;
          submitting.frame("StateUpdate", {
            state_revision: 2,
            state: remoteState("stale-said"),
            events: [saidEvent],
            log_entries: [saidLog],
            full_key: t.fullKey,
          }, sayingCommand.command_id);
          await sendingSaying;
        } else {
          // Deliver the submitting seat's loopback reply FIRST while deliberately
          // delaying the other seats' reports. The native revision barrier has not
          // published rev 2 yet, so the host must not acknowledge the saying early.
          submitting.frame(mode === "delivered" ? "StateUpdate" : "StateWithheld", mode === "delivered"
            ? {
              state_revision: 2,
              state: remoteState("said"),
              events: [saidEvent],
              log_entries: [saidLog],
              full_key: t.fullKey,
            }
            : { state_revision: 2, withheld: { type: "StateUpdate" }, reason: "too large", full_key: t.fullKey },
          sayingCommand.command_id);
          await sendingSaying;
          await flushPromises(20);
          expect(await t.p1.getSentMessages()).not.toContainEqual(expect.objectContaining({ type: "saying_result" }));
          expect(await t.p1.getSentMessages()).not.toContainEqual(expect.objectContaining({ revision: 2 }));
          expect(sayingResolved).not.toHaveBeenCalled();
          expect(await guest.getState()).not.toEqual(remoteState("said"));

          // Now release the delayed reports on the other seats so the barrier publishes rev 2.
          for (const socket of [AuditSocket.sockets[0], AuditSocket.sockets[2]]) {
            t.stateUpdate(socket, 2, remoteState("said"));
          }
        }

        const expectedDelivery = mode === "delivered"
          ? undefined
          : mode === "withheld"
            ? "withheld"
            : "advanced";
        const expectedType = mode === "withheld" ? "state_withheld" : "state_update";
        const expectedRev = mode === "overtaken" ? 3 : 2;
        const expectedCompletion = {
          payment: 7,
          seq: 1,
          ...(expectedDelivery !== undefined ? { delivery: expectedDelivery } : {}),
        };
        await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
          type: expectedType,
          revision: expectedRev,
          completedSayings: [expectedCompletion],
        })));
        const framesForSaying = (await t.p1.getSentMessages()) as P2PMessage[];
        // Completion rides atomically on the state publication, never on a
        // separate revision-less `saying_result` that could settle ahead of decode.
        expect(framesForSaying).not.toContainEqual(expect.objectContaining({ type: "saying_result" }));
        expect(framesForSaying).not.toContainEqual(expect.objectContaining({ type: "action_noop" }));
        expect(framesForSaying).not.toContainEqual(expect.objectContaining({ requestId }));
        for (const frame of framesForSaying) await conn.simulateData(frame);
        t.p1.sent.length = 0;

        await vi.waitFor(() => expect(sayingResolved).toHaveBeenCalledExactlyOnceWith({
          events: [],
          log_entries: [],
          ...(expectedDelivery !== undefined ? { delivery: expectedDelivery } : {}),
        }));
        expect(sayingRejected).not.toHaveBeenCalled();

        // Guest ACKs the saying completion so the host retires its echo.
        const sayingAck = ((await conn.getSentMessages()) as P2PMessage[]).find(
          (frame): frame is Extract<P2PMessage, { type: "state_ack" }> =>
            frame.type === "state_ack" && frame.revision === expectedRev && Boolean(frame.ackedSayings?.length),
        );
        expect(sayingAck).toEqual(expect.objectContaining({
          type: "state_ack",
          revision: expectedRev,
          ackedSayings: [{ payment: 7, seq: 1 }],
        }));
        if (sayingAck) await t.p1.simulateData(sayingAck);
        (t.adapter as unknown as { queueLaggingRedeliveries: () => void }).queueLaggingRedeliveries();
        await flushPromises(20);
        expect(((await t.p1.getSentMessages()) as P2PMessage[]).filter(
          (frame) => frame.type === "state_update" || frame.type === "state_withheld",
        )).toEqual([]);

        // Events travel exclusively on the revision publication path, presented once,
        // and for a delivered saying the guest could already read its new board when settled:
        const stateChanges = guestEvents.filter((event) => event.type === "stateChanged");
        if (mode === "delivered") {
          expect(boardAtSayingSettlement).toEqual(remoteState("said"));
          expect(stateChanges).toEqual([expect.objectContaining({
            type: "stateChanged",
            events: [saidEvent],
            logEntries: [saidLog],
          })]);
        } else if (mode === "withheld") {
          expect(stateChanges).toEqual([]);
          expect(guestEvents).toContainEqual(expect.objectContaining({
            type: "stateDelivery",
            withheld: expect.objectContaining({ revision: 2 }),
          }));
        } else {
          expect(boardAtSayingSettlement).toEqual(remoteState("newer-board"));
          expect(stateChanges).toEqual([]);
          expect(await guest.getState()).toEqual(remoteState("newer-board"));
        }

        // The saying's reply and its revision's fan-out left the ordinary
        // command waiting for its own reply.
        await flushPromises(20);
        expect(ordinaryResolved).not.toHaveBeenCalled();
        expect(ordinaryRejected).not.toHaveBeenCalled();

        // The host now forwards the ordinary command; its own reply settles it.
        const ordinaryRev = mode === "overtaken" ? 4 : 3;
        await vi.waitFor(() => expect(commands()).toHaveLength(2));
        const ordinaryCommand = commands()[1];
        if (typeof ordinaryCommand.command_id !== "number") throw new Error("Missing loopback command id");
        for (const socket of [AuditSocket.sockets[0], AuditSocket.sockets[2]]) {
          t.stateUpdate(socket, ordinaryRev, remoteState("passed"));
        }
        submitting.frame(mode === "withheld" ? "StateWithheld" : "StateUpdate", mode === "withheld"
          ? { state_revision: ordinaryRev, withheld: { type: "StateUpdate" }, reason: "too large", full_key: t.fullKey }
          : { state_revision: ordinaryRev, state: remoteState("passed"), events: [], full_key: t.fullKey },
        ordinaryCommand.command_id);
        await sendingOrdinary;
        await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
          revision: ordinaryRev, requestId,
        })));
        for (const frame of await t.p1.getSentMessages()) await conn.simulateData(frame);
        await vi.waitFor(() => expect(ordinaryResolved).toHaveBeenCalledOnce());
        expect(ordinaryRejected).not.toHaveBeenCalled();
        expect(sayingResolved).toHaveBeenCalledOnce();
      } finally {
        guest.dispose();
        t.adapter.dispose();
      }
    },
  );

  it.each(["delivered", "withheld", "overtaken-after-drop"] as const)(
    "keeps a native direct saying pending across a dropped first board frame until redelivery applies (%s)",
    async (mode) => {
      const t = await nativeTable(true);
      const conn = new FakeDataConnection();
      const guest = new P2PGuestAdapter(
        { player: { main_deck: [], sideboard: [] } },
        createFakePeer().peer as unknown as Peer,
        "host-peer",
        conn as unknown as DataConnection,
      );
      try {
        await guest.initialize();
        const setup = (await t.p1.getSentMessages()).find((frame) => (frame as P2PMessage).type === "game_setup");
        expect(setup).toBeDefined();
        await conn.simulateData(setup);
        await guest.initializeGame();
        t.p1.stopAcking();
        for (const frame of (await conn.getSentMessages()) as P2PMessage[]) {
          if (frame.type === "state_ack") await t.p1.simulateData(frame);
        }
        conn.sent.length = 0;
        t.p1.sent.length = 0;
        t.p2.sent.length = 0;

        const preSayingBoard = await guest.getState();
        const guestEvents: P2PAdapterEvent[] = [];
        guest.onEvent((event) => guestEvents.push(event));

        const saying: GameAction = {
          type: "SayPhrase",
          data: { payment: 9, seq: 1, at_ms: 100, report: "Saying" },
        };
        const sayingResolved = vi.fn();
        const sayingRejected = vi.fn();
        let boardAtSayingSettlement: GameState | null = null;
        void guest.submitAction(saying, 1).then(async (result) => {
          boardAtSayingSettlement = await guest.getState();
          sayingResolved(result);
        }, sayingRejected);

        const sayingFrame = await vi.waitFor(async () => {
          const outbound = (await conn.getSentMessages()) as P2PMessage[];
          const frame = outbound.find((m) => m.type === "action" && m.action.type === "SayPhrase");
          expect(frame).toBeDefined();
          return frame!;
        });
        const sendingSaying = t.p1.simulateData(sayingFrame);
        const submitting = AuditSocket.sockets[1];
        await vi.waitFor(() => expect(submitting.sent.filter((frame) => frame.type === "Action")).toHaveLength(1));
        const sayingCommand = submitting.sent.find((frame) => frame.type === "Action")!;
        if (typeof sayingCommand.command_id !== "number") throw new Error("Missing loopback command id");

        const saidEvent = { type: "PhraseSaid", data: { player: 1, phrase: "Toy Boat" } } as unknown as GameEvent;
        const saidLog = debugLogEntry("said-dropped");

        // Submitting seat reports rev 2 first while other seats are delayed.
        submitting.frame(
          mode === "withheld" ? "StateWithheld" : "StateUpdate",
          mode === "withheld"
            ? { state_revision: 2, withheld: { type: "StateUpdate" }, reason: "too large", full_key: t.fullKey }
            : {
              state_revision: 2,
              state: remoteState("said-after-drop"),
              events: [saidEvent],
              log_entries: [saidLog],
              full_key: t.fullKey,
            },
          sayingCommand.command_id,
        );
        await sendingSaying;
        await flushPromises(20);
        expect(await t.p1.getSentMessages()).toEqual([]);
        expect(sayingResolved).not.toHaveBeenCalled();

        // Release the delayed other-seat reports so the host emits rev 2.
        for (const socket of [AuditSocket.sockets[0], AuditSocket.sockets[2]]) {
          t.stateUpdate(socket, 2, remoteState("said-after-drop"));
        }
        const firstType = mode === "withheld" ? "state_withheld" : "state_update";
        await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
          type: firstType,
          revision: 2,
          completedSayings: [{
            payment: 9,
            seq: 1,
            ...(mode === "withheld" ? { delivery: "withheld" } : {}),
          }],
        })));
        // No out-of-band saying_result frame was sent alongside the board.
        expect(await t.p1.getSentMessages()).not.toContainEqual(expect.objectContaining({ type: "saying_result" }));

        // Simulate the seated guest dropping that first board frame during decode:
        // session stays open, no board applies, and the saying MUST stay pending.
        t.p1.sent.length = 0;
        await conn.simulateData(new Uint8Array([0x00]));
        await flushPromises(20);
        expect(conn.open).toBe(true);
        expect(sayingResolved).not.toHaveBeenCalled();
        expect(sayingRejected).not.toHaveBeenCalled();
        expect(await guest.getState()).toEqual(preSayingBoard);

        if (mode === "overtaken-after-drop") {
          // Before redelivery, a later revision lands on every seat; the guest
          // receives rev 3 and must settle the dropped saying as `advanced`.
          for (const socket of AuditSocket.sockets) {
            t.stateUpdate(socket, 3, remoteState("later-board"));
          }
          await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
            type: "state_update",
            revision: 3,
            completedSayings: [{ payment: 9, seq: 1, delivery: "advanced" }],
          })));
        } else {
          // Host redelivery sweep resends the rev 2 board (or withheld notice)
          // carrying the unacked saying completion.
          (t.adapter as unknown as { queueLaggingRedeliveries: () => void }).queueLaggingRedeliveries();
          await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
            type: firstType,
            revision: 2,
            completedSayings: [{
              payment: 9,
              seq: 1,
              ...(mode === "withheld" ? { delivery: "withheld" } : {}),
            }],
          })));
        }

        const recoveredFrames = [...(await t.p1.getSentMessages())] as P2PMessage[];
        expect(recoveredFrames).not.toContainEqual(expect.objectContaining({ type: "saying_result" }));
        t.p1.sent.length = 0;
        for (const frame of recoveredFrames) await conn.simulateData(frame);

        const expectedDelivery = mode === "delivered"
          ? undefined
          : mode === "withheld"
            ? "withheld"
            : "advanced";
        await vi.waitFor(() => expect(sayingResolved).toHaveBeenCalledExactlyOnceWith({
          events: [],
          log_entries: [],
          ...(expectedDelivery !== undefined ? { delivery: expectedDelivery } : {}),
        }));
        expect(sayingRejected).not.toHaveBeenCalled();

        if (mode === "delivered") {
          expect(boardAtSayingSettlement).toEqual(remoteState("said-after-drop"));
        } else if (mode === "overtaken-after-drop") {
          expect(boardAtSayingSettlement).toEqual(remoteState("later-board"));
        } else {
          expect(guestEvents).toContainEqual(expect.objectContaining({
            type: "stateDelivery",
            withheld: expect.objectContaining({ revision: 2 }),
          }));
        }

        // Guest ACKs the recovered frame; host retires the saying echo and stops resending.
        const ackRev = mode === "overtaken-after-drop" ? 3 : 2;
        const recoveryAck = ((await conn.getSentMessages()) as P2PMessage[]).find(
          (frame): frame is Extract<P2PMessage, { type: "state_ack" }> =>
            frame.type === "state_ack" && frame.revision === ackRev && Boolean(frame.ackedSayings?.length),
        );
        expect(recoveryAck).toEqual(expect.objectContaining({
          type: "state_ack",
          revision: ackRev,
          ackedSayings: [{ payment: 9, seq: 1 }],
        }));
        if (recoveryAck) await t.p1.simulateData(recoveryAck);
        (t.adapter as unknown as { queueLaggingRedeliveries: () => void }).queueLaggingRedeliveries();
        await flushPromises(20);
        expect(((await t.p1.getSentMessages()) as P2PMessage[]).filter(
          (frame) => frame.type === "state_update" || frame.type === "state_withheld",
        )).toEqual([]);
      } finally {
        guest.dispose();
        t.adapter.dispose();
      }
    },
  );

  it("does not let a prior withheld saying's revision falsely claim a back-to-back native saying on replacement StateUpdate", async () => {
    const t = await nativeTable(true);
    const conn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      createFakePeer().peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    try {
      await guest.initialize();
      const setup = (await t.p1.getSentMessages()).find((frame) => (frame as P2PMessage).type === "game_setup");
      expect(setup).toBeDefined();
      await conn.simulateData(setup);
      await guest.initializeGame();
      t.p1.stopAcking();
      for (const frame of (await conn.getSentMessages()) as P2PMessage[]) {
        if (frame.type === "state_ack") await t.p1.simulateData(frame);
      }
      conn.sent.length = 0;
      t.p1.sent.length = 0;

      const firstPromise = guest.submitAction(
        { type: "SayPhrase", data: { payment: 12, seq: 1, at_ms: 100, report: "Saying" } },
        1,
      );
      const secondPromise = guest.submitAction(
        { type: "SayPhrase", data: { payment: 12, seq: 2, at_ms: 200, report: "Saying" } },
        1,
      );
      const secondRejected = vi.fn();
      const secondResolved = vi.fn();
      void secondPromise.then(secondResolved, secondRejected);

      const outbound = await vi.waitFor(async () => {
        const frames = ((await conn.getSentMessages()) as P2PMessage[])
          .filter((frame) => frame.type === "action" && frame.action.type === "SayPhrase");
        expect(frames).toHaveLength(2);
        return frames;
      });
      const [firstFrame, secondFrame] = outbound;

      // Hold saying #2 inside the bridge's pre-submit await (`ensureAttached`,
      // which reattaches a detached seat over the network). In that window the
      // host has already opened saying #2's echo, but seat 1's socket has not
      // yet been handed the command, so a seat-1 report landing there is the
      // ambient view the settlement marker must not mistake for saying #2.
      const bridge = (t.adapter as unknown as {
        nativeBridge: { ensureAttached: (playerId: number) => Promise<void> };
      }).nativeBridge;
      const ensureAttached = bridge.ensureAttached.bind(bridge);
      let holdNextSeat1Attach = false;
      let secondSayingHeld = false;
      let releaseSecondSaying!: () => void;
      const secondSayingGate = new Promise<void>((resolve) => { releaseSecondSaying = resolve; });
      bridge.ensureAttached = async (playerId: number) => {
        if (holdNextSeat1Attach && playerId === 1) {
          holdNextSeat1Attach = false;
          secondSayingHeld = true;
          await secondSayingGate;
        }
        return ensureAttached(playerId);
      };

      const sendingFirst = t.p1.simulateData(firstFrame);
      const sendingSecond = t.p1.simulateData(secondFrame);

      const submitting = AuditSocket.sockets[1];
      const commands = () => submitting.sent.filter((frame) => frame.type === "Action");
      await vi.waitFor(() => expect(commands()).toHaveLength(1));
      const firstCmd = commands()[0];
      if (typeof firstCmd.command_id !== "number") throw new Error("Missing first command id");
      holdNextSeat1Attach = true;

      // Saying #1 settles on StateWithheld(rev=2); seat 1's cachedStateRevision stays 1.
      submitting.frame("StateWithheld", {
        state_revision: 2,
        withheld: { type: "StateUpdate" },
        reason: "too large",
        full_key: t.fullKey,
      }, firstCmd.command_id);
      for (const socket of [AuditSocket.sockets[0], AuditSocket.sockets[2]]) {
        t.stateUpdate(socket, 2, remoteState("rev2"));
      }
      await sendingFirst;
      await vi.waitFor(() => expect(secondSayingHeld).toBe(true));
      expect(commands()).toHaveLength(1);

      // Deliver a replacement StateUpdate(rev=2) on seat 1 after saying #2's
      // echo opened and before saying #2 reaches the server. Saying #1's
      // settlement revision is scoped to its own emit, so this ambient rev-2
      // view must NOT claim saying #2 into sayingEchoes.
      submitting.frame("StateUpdate", {
        state_revision: 2,
        state: remoteState("rev2-replacement"),
        events: [],
        full_key: t.fullKey,
      });
      await flushPromises(20);
      releaseSecondSaying();

      await vi.waitFor(() => expect(commands()).toHaveLength(2));
      const secondCmd = commands()[1];
      if (typeof secondCmd.command_id !== "number") throw new Error("Missing second command id");
      await flushPromises(20);

      // Saying #2 is still pending at the server. The host holds an echo only
      // for saying #1; a falsely claimed saying #2 would wait here for the
      // seat's next publication, where no flush-time check could see it.
      const host = t.adapter as unknown as {
        sayingEchoes: Map<number, Map<string, unknown>>;
        queueLaggingRedeliveries: () => void;
      };
      expect([...(host.sayingEchoes.get(1)?.keys() ?? [])]).toEqual(["12:1"]);

      // Drive the seat's next publication while saying #2 is pending: the
      // redelivery sweep resends the rev-2 notice the guest has not acked. It
      // completes saying #1 and must not claim saying #2.
      host.queueLaggingRedeliveries();
      const redelivered = await vi.waitFor(async () => {
        const frames = ((await t.p1.getSentMessages()) as P2PMessage[]).filter(
          (frame) => (frame.type === "state_update" || frame.type === "state_withheld") && frame.revision === 2,
        );
        expect(frames.length).toBeGreaterThanOrEqual(2);
        return frames;
      });
      for (const frame of redelivered) {
        if (frame.type !== "state_update" && frame.type !== "state_withheld") continue;
        expect(frame.completedSayings).toEqual([{ payment: 12, seq: 1, delivery: "withheld" }]);
      }
      const beforeRejection = [...(await t.p1.getSentMessages())] as P2PMessage[];
      t.p1.sent.length = 0;
      for (const frame of beforeRejection) await conn.simulateData(frame);
      await expect(firstPromise).resolves.toEqual({ events: [], log_entries: [], delivery: "withheld" });
      await flushPromises(20);
      expect(secondResolved).not.toHaveBeenCalled();
      expect(secondRejected).not.toHaveBeenCalled();

      // Server rejects saying #2.
      submitting.frame("ActionRejected", {
        rejection: {
          code: "action_not_allowed",
          disposition: "unavailable",
          message: "Payment already expired",
          related_object_ids: [],
        },
        full_key: t.fullKey,
      }, secondCmd.command_id);
      await sendingSecond;
      host.queueLaggingRedeliveries();
      await flushPromises(20);

      const sentToGuest = [...(await t.p1.getSentMessages())] as P2PMessage[];
      // Saying #2 must NOT appear in any state_update/state_withheld completedSayings.
      for (const frame of sentToGuest) {
        if (frame.type === "state_update" || frame.type === "state_withheld") {
          expect(frame.completedSayings ?? []).not.toContainEqual(expect.objectContaining({ payment: 12, seq: 2 }));
        }
      }
      for (const frame of sentToGuest) await conn.simulateData(frame);

      await expect(firstPromise).resolves.toEqual({ events: [], log_entries: [], delivery: "withheld" });
      await vi.waitFor(() => expect(secondRejected).toHaveBeenCalledOnce());
      expect(secondResolved).not.toHaveBeenCalled();
    } finally {
      guest.dispose();
      t.adapter.dispose();
    }
  });

  it(
    "classifies a stale native guest saying interaction as advanced instead of action_noop while keeping an unrelated guest command parked",
    async () => {
      const t = await nativeTable(true);
      const conn1 = new FakeDataConnection();
      const conn2 = new FakeDataConnection();
      const guest1 = new P2PGuestAdapter(
        { player: { main_deck: [], sideboard: [] } },
        createFakePeer().peer as unknown as Peer,
        "host-peer",
        conn1 as unknown as DataConnection,
      );
      const guest2 = new P2PGuestAdapter(
        { player: { main_deck: [], sideboard: [] } },
        createFakePeer().peer as unknown as Peer,
        "host-peer",
        conn2 as unknown as DataConnection,
      );
      try {
        await guest1.initialize();
        await guest2.initialize();
        const setup1 = (await t.p1.getSentMessages()).find((m) => (m as P2PMessage).type === "game_setup");
        const setup2 = (await t.p2.getSentMessages()).find((m) => (m as P2PMessage).type === "game_setup");
        if (!setup1 || !setup2) throw new Error("Missing game_setup frames");
        await conn1.simulateData(setup1);
        await conn2.simulateData(setup2);
        await guest1.initializeGame();
        await guest2.initializeGame();
        t.p1.sent.length = 0;
        t.p2.sent.length = 0;

        const guest1Events: P2PAdapterEvent[] = [];
        guest1.onEvent((event) => guest1Events.push(event));

        // Guest 2 parks an ordinary preference command.
        const guest2Resolved = vi.fn();
        const guest2Rejected = vi.fn();
        void guest2.submitAction({ type: "SetPhaseStops", data: { stops: [] } }, 2).then(
          guest2Resolved,
          guest2Rejected,
        );
        const guest2RequestId = await lastRequestId(conn2, "action");
        const guest2Frame = ((await conn2.getSentMessages()) as P2PMessage[]).find(
          (frame) => frame.type === "action" && frame.requestId === guest2RequestId,
        );
        if (!guest2Frame) throw new Error("Missing guest 2 action frame");

        // Guest 1 submits Toy Boat's projected saying interaction.
        const submission: InteractionSubmission = {
          interactionId: "say-boat-stale-native" as InteractionId,
          response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
        };
        const stalePromise = guest1.submitInteraction(submission, 1);
        const guest1RequestId = await lastRequestId(conn1, "interaction");
        const guest1Frame = ((await conn1.getSentMessages()) as P2PMessage[]).find(
          (frame) => frame.type === "interaction" && frame.requestId === guest1RequestId,
        );
        if (!guest1Frame) throw new Error("Missing guest 1 interaction frame");

        const sendingInteraction = t.p1.simulateData(guest1Frame);
        const socket1 = AuditSocket.sockets[1];
        const interactions = () => socket1.sent.filter((frame) => frame.type === "Interaction");
        await vi.waitFor(() => expect(interactions()).toHaveLength(1));
        const sayingCommand = interactions()[0];
        if (typeof sayingCommand.command_id !== "number") throw new Error("Missing loopback command id");

        // A newer board (rev 3) overtakes the saying across all seats before
        // seat 1's stale correlated rev-2 reply arrives on the loopback socket.
        for (const socket of AuditSocket.sockets) {
          t.stateUpdate(socket, 3, remoteState("native-newer-board"));
        }
        await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "state_update", revision: 3,
        })));
        for (const frame of await t.p1.getSentMessages()) await conn1.simulateData(frame);
        for (const frame of await t.p2.getSentMessages()) await conn2.simulateData(frame);
        t.p1.sent.length = 0;
        t.p2.sent.length = 0;
        guest1Events.length = 0;

        // Forward guest 1's ACK for rev 3 so its acked revision is already caught up.
        for (const ack of ((await conn1.getSentMessages()) as P2PMessage[]).filter((m) => m.type === "state_ack")) {
          await t.p1.simulateData(ack);
        }

        // Now deliver seat 1's stale correlated StateUpdate (rev 2 < rev 3).
        const saidEvent = { type: "PhraseSaid", data: { player: 1, phrase: "Toy Boat" } } as unknown as GameEvent;
        socket1.frame("StateUpdate", {
          state_revision: 2,
          state: remoteState("native-stale-said"),
          events: [saidEvent],
          saying: true,
          full_key: t.fullKey,
        }, sayingCommand.command_id);

        await sendingInteraction;
        await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "state_update",
          revision: 3,
          completedRequestId: guest1RequestId,
        })));
        const staleFrames = (await t.p1.getSentMessages()) as P2PMessage[];
        expect(staleFrames).not.toContainEqual(expect.objectContaining({ type: "action_noop" }));
        for (const frame of staleFrames) await conn1.simulateData(frame);
        t.p1.sent.length = 0;

        await expect(stalePromise).resolves.toEqual({
          events: [],
          log_entries: [],
          delivery: "advanced",
        });
        expect(guest1Events.filter((event) => event.type === "stateChanged")).toEqual([]);
        expect(await guest1.getState()).toEqual(remoteState("native-newer-board"));

        // Retire the host's recovery echo via guest 1's state_ack.
        for (const ack of ((await conn1.getSentMessages()) as P2PMessage[]).filter(
          (m) => m.type === "state_ack" && m.completedRequestId === guest1RequestId,
        )) {
          await t.p1.simulateData(ack);
        }

        // Guest 2's unrelated command is still parked.
        await flushPromises(20);
        expect(guest2Resolved).not.toHaveBeenCalled();
        expect(guest2Rejected).not.toHaveBeenCalled();

        // A genuine native ActionNoOp still resolves distinctly as `delivery: "no-op"`.
        const noopPromise = guest1.submitInteraction(submission, 1);
        const noopRequestId = await lastRequestId(conn1, "interaction", guest1RequestId);
        const noopFrame = ((await conn1.getSentMessages()) as P2PMessage[]).find(
          (frame) => frame.type === "interaction" && frame.requestId === noopRequestId,
        );
        if (!noopFrame) throw new Error("Missing guest 1 noop interaction frame");
        const sendingNoop = t.p1.simulateData(noopFrame);
        await vi.waitFor(() => expect(interactions()).toHaveLength(2));
        const noopCommand = interactions()[1];
        if (typeof noopCommand.command_id !== "number") throw new Error("Missing noop loopback command id");
        socket1.frame("ActionNoOp", {}, noopCommand.command_id);
        await sendingNoop;
        await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "action_noop",
          requestId: noopRequestId,
        })));
        for (const frame of await t.p1.getSentMessages()) await conn1.simulateData(frame);
        t.p1.sent.length = 0;
        await expect(noopPromise).resolves.toEqual({
          events: [],
          log_entries: [],
          delivery: "no-op",
        });

        // Guest 2's unrelated command settles only on its own receipt.
        expect(guest2Resolved).not.toHaveBeenCalled();
        const sendingGuest2 = t.p2.simulateData(guest2Frame);
        const socket2 = AuditSocket.sockets[2];
        await vi.waitFor(() => expect(socket2.sent.some((frame) => frame.type === "Action")).toBe(true));
        const guest2Command = socket2.sent.find((frame) => frame.type === "Action");
        if (typeof guest2Command?.command_id !== "number") throw new Error("Missing guest 2 loopback command id");
        for (const socket of [AuditSocket.sockets[0], AuditSocket.sockets[1]]) {
          t.stateUpdate(socket, 4, remoteState("guest2-stops-saved"));
        }
        socket2.frame("StateUpdate", {
          state_revision: 4,
          state: remoteState("guest2-stops-saved"),
          events: [],
          full_key: t.fullKey,
        }, guest2Command.command_id);
        await sendingGuest2;
        await vi.waitFor(async () => expect(await t.p2.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "state_update",
          revision: 4,
          requestId: guest2RequestId,
        })));
        for (const frame of await t.p2.getSentMessages()) await conn2.simulateData(frame);
        await vi.waitFor(() => expect(guest2Resolved).toHaveBeenCalledOnce());
        expect(guest2Rejected).not.toHaveBeenCalled();
      } finally {
        guest1.dispose();
        guest2.dispose();
        t.adapter.dispose();
      }
    },
  );

  it(
    "delivers a late native recovery echo without deadlocking deliveryQueue when a stale completion arrives mid-publication",
    async () => {
      const t = await nativeTable(true);
      const conn1 = new FakeDataConnection();
      const guest1 = new P2PGuestAdapter(
        { player: { main_deck: [], sideboard: [] } },
        createFakePeer().peer as unknown as Peer,
        "host-peer",
        conn1 as unknown as DataConnection,
      );
      try {
        await guest1.initialize();
        const setup1 = (await t.p1.getSentMessages()).find((m) => (m as P2PMessage).type === "game_setup");
        if (!setup1) throw new Error("Missing game_setup frame");
        await conn1.simulateData(setup1);
        await guest1.initializeGame();
        for (const ack of ((await conn1.getSentMessages()) as P2PMessage[]).filter((m) => m.type === "state_ack")) {
          await t.p1.simulateData(ack);
        }
        t.p1.sent.length = 0;

        // Guest 1 submits a saying interaction.
        const submission: InteractionSubmission = {
          interactionId: "say-boat-inflight-recovery" as InteractionId,
          response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
        };
        const stalePromise = guest1.submitInteraction(submission, 1);
        const guest1RequestId = await lastRequestId(conn1, "interaction");
        const guest1Frame = ((await conn1.getSentMessages()) as P2PMessage[]).find(
          (frame) => frame.type === "interaction" && frame.requestId === guest1RequestId,
        );
        if (!guest1Frame) throw new Error("Missing guest 1 interaction frame");

        const sendingInteraction = t.p1.simulateData(guest1Frame);
        const socket1 = AuditSocket.sockets[1];
        await vi.waitFor(() => expect(socket1.sent.some((frame) => frame.type === "Interaction")).toBe(true));
        const sayingCommand = socket1.sent.find((frame) => frame.type === "Interaction");
        if (typeof sayingCommand?.command_id !== "number") throw new Error("Missing loopback command id");

        // Park handleNativeRevision's sendStatePublication for rev 3 so the stale
        // rev-2 completion claims its recovery echo while handleNativeRevision is
        // suspended inside deliveryQueue.
        let parkNextSend = true;
        const gate: { onParked: (() => void) | null; release: (() => void) | null } = {
          onParked: null,
          release: null,
        };
        const parked = new Promise<void>((resolve) => {
          gate.onParked = resolve;
        });
        const hostSessions = (t.adapter as unknown as {
          guestSessions: Map<number, { send: (msg: P2PMessage) => Promise<boolean> }>;
        }).guestSessions;
        const session1 = hostSessions.get(1)!;
        const origSessionSend = session1.send.bind(session1);
        session1.send = vi.fn(async (msg: P2PMessage) => {
          if (parkNextSend && msg.type === "state_update" && msg.revision === 3) {
            parkNextSend = false;
            const accepted = await origSessionSend(msg);
            await new Promise<void>((resolve) => {
              gate.release = resolve;
              gate.onParked?.();
            });
            return accepted;
          }
          return origSessionSend(msg);
        });

        // Trigger rev 3 across all seats; handleNativeRevision parks inside Promise.all(sends).
        for (const socket of AuditSocket.sockets) {
          t.stateUpdate(socket, 3, remoteState("inflight-rev-3"));
        }
        await parked;

        // While rev 3 is mid-publication, seat 1's stale rev-2 correlated reply arrives.
        socket1.frame("StateUpdate", {
          state_revision: 2,
          state: remoteState("stale-rev-2"),
          events: [],
          saying: true,
          full_key: t.fullKey,
        }, sayingCommand.command_id);
        await sendingInteraction;

        // Release rev 3's parked send: handleNativeRevision must trigger the
        // recovery redelivery directly without deadlocking deliveryQueue.
        gate.release?.();

        await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "state_update",
          revision: 3,
          completedRequestId: guest1RequestId,
        })));
        for (const frame of await t.p1.getSentMessages()) await conn1.simulateData(frame);
        t.p1.sent.length = 0;

        await expect(stalePromise).resolves.toEqual({
          events: [],
          log_entries: [],
          delivery: "advanced",
        });

        // Prove deliveryQueue and revisionQueue are not wedged: rev 4 still publishes to all seats.
        for (const socket of AuditSocket.sockets) {
          t.stateUpdate(socket, 4, remoteState("post-recovery-rev-4"));
        }
        await vi.waitFor(async () => expect(await t.p1.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "state_update",
          revision: 4,
          state: remoteState("post-recovery-rev-4"),
        })));
      } finally {
        guest1.dispose();
        t.adapter.dispose();
      }
    },
  );

  it.each(["delivered", "withheld", "overtaken"] as const)(
    "preserves the sidecar's delivery disposition on a native host's direct saying with events presented once (%s)",
    async (mode) => {
      const t = await nativeTable(true);
      try {
        const hostEvents: P2PAdapterEvent[] = [];
        t.adapter.onEvent((event) => hostEvents.push(event));

        const saying: GameAction = {
          type: "SayPhrase",
          data: { payment: 9, seq: 1, at_ms: 250, report: "Saying" },
        };
        const hostSocket = AuditSocket.sockets[0];
        const submitPromise = t.adapter.submitAction(saying, 0);
        await vi.waitFor(() => expect(hostSocket.sent.some((frame) => frame.type === "Action")).toBe(true));
        const sayingCommand = hostSocket.sent.find((frame) => frame.type === "Action");
        if (typeof sayingCommand?.command_id !== "number") throw new Error("Missing host loopback command id");

        const saidEvent = { type: "PhraseSaid", data: { player: 0, phrase: "Toy Boat" } } as unknown as GameEvent;
        const saidLog = debugLogEntry("host-said-toy-boat");

        if (mode === "overtaken") {
          for (const socket of AuditSocket.sockets) {
            t.stateUpdate(socket, 3, remoteState("host-newer-board"));
          }
          await vi.waitFor(() => expect(hostEvents).toContainEqual(expect.objectContaining({
            type: "stateChanged",
          })));
          hostEvents.length = 0;
          hostSocket.frame("StateUpdate", {
            state_revision: 2,
            state: remoteState("host-stale-said"),
            events: [saidEvent],
            log_entries: [saidLog],
            full_key: t.fullKey,
          }, sayingCommand.command_id);
        } else {
          for (const socket of [AuditSocket.sockets[1], AuditSocket.sockets[2]]) {
            t.stateUpdate(socket, 2, remoteState("host-said"));
          }
          hostSocket.frame(mode === "delivered" ? "StateUpdate" : "StateWithheld", mode === "delivered"
            ? {
              state_revision: 2,
              state: remoteState("host-said"),
              events: [saidEvent],
              log_entries: [saidLog],
              full_key: t.fullKey,
            }
            : { state_revision: 2, withheld: { type: "StateUpdate" }, reason: "too large", full_key: t.fullKey },
          sayingCommand.command_id);
        }

        const expectedDelivery = mode === "delivered"
          ? undefined
          : mode === "withheld"
            ? "withheld"
            : "advanced";
        await expect(submitPromise).resolves.toEqual({
          events: [],
          log_entries: [],
          ...(expectedDelivery !== undefined ? { delivery: expectedDelivery } : {}),
        });

        await flushPromises(20);
        const stateChanges = hostEvents.filter((event) => event.type === "stateChanged");
        if (mode === "delivered") {
          expect(stateChanges).toEqual([expect.objectContaining({
            type: "stateChanged",
            events: [saidEvent],
            logEntries: [saidLog],
          })]);
        } else if (mode === "withheld") {
          expect(stateChanges).toEqual([]);
          expect(hostEvents).toContainEqual(expect.objectContaining({
            type: "stateDelivery",
            withheld: expect.objectContaining({ revision: 2 }),
          }));
        } else {
          expect(stateChanges).toEqual([]);
          expect(await t.adapter.getState()).toEqual(remoteState("host-newer-board"));
        }
      } finally {
        t.adapter.dispose();
      }
    },
  );

  it.each(["delivered", "withheld", "overtaken"] as const)(
    "preserves the sidecar's delivery disposition on a native host's saying interaction with events presented once (%s)",
    async (mode) => {
      const t = await nativeTable(true);
      try {
        const hostEvents: P2PAdapterEvent[] = [];
        t.adapter.onEvent((event) => hostEvents.push(event));

        const submission: InteractionSubmission = {
          interactionId: "say-boat-host" as InteractionId,
          response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
        };
        const hostSocket = AuditSocket.sockets[0];
        const submitPromise = t.adapter.submitInteraction(submission, 0);
        await vi.waitFor(() => expect(hostSocket.sent.some((frame) => frame.type === "Interaction")).toBe(true));
        const sayingCommand = hostSocket.sent.find((frame) => frame.type === "Interaction");
        if (typeof sayingCommand?.command_id !== "number") throw new Error("Missing host loopback command id");

        const saidEvent = { type: "PhraseSaid", data: { player: 0, phrase: "Toy Boat" } } as unknown as GameEvent;
        const saidLog = debugLogEntry("host-interaction-said-toy-boat");

        if (mode === "overtaken") {
          for (const socket of AuditSocket.sockets) {
            t.stateUpdate(socket, 3, remoteState("host-interaction-newer"));
          }
          await vi.waitFor(() => expect(hostEvents).toContainEqual(expect.objectContaining({
            type: "stateChanged",
          })));
          hostEvents.length = 0;
          hostSocket.frame("StateUpdate", {
            state_revision: 2,
            state: remoteState("host-interaction-stale-said"),
            events: [saidEvent],
            log_entries: [saidLog],
            saying: true,
            full_key: t.fullKey,
          }, sayingCommand.command_id);
        } else {
          for (const socket of [AuditSocket.sockets[1], AuditSocket.sockets[2]]) {
            t.stateUpdate(socket, 2, remoteState("host-interaction-said"));
          }
          hostSocket.frame(mode === "delivered" ? "StateUpdate" : "StateWithheld", mode === "delivered"
            ? {
              state_revision: 2,
              state: remoteState("host-interaction-said"),
              events: [saidEvent],
              log_entries: [saidLog],
              saying: true,
              full_key: t.fullKey,
            }
            : {
              state_revision: 2,
              withheld: { type: "StateUpdate" },
              reason: "too large",
              saying: true,
              full_key: t.fullKey,
            },
          sayingCommand.command_id);
        }

        const expectedDelivery = mode === "delivered"
          ? undefined
          : mode === "withheld"
            ? "withheld"
            : "advanced";
        // The native revision barrier (`handleNativeRevision`) is the single presenter
        // for host sayings, so submitInteraction returns empty events/logs and preserves delivery.
        await expect(submitPromise).resolves.toEqual({
          events: [],
          log_entries: [],
          ...(expectedDelivery !== undefined ? { delivery: expectedDelivery } : {}),
        });

        await flushPromises(20);
        const stateChanges = hostEvents.filter((event) => event.type === "stateChanged");
        if (mode === "delivered") {
          expect(stateChanges).toEqual([expect.objectContaining({
            type: "stateChanged",
            events: [saidEvent],
            logEntries: [saidLog],
          })]);
        } else if (mode === "withheld") {
          expect(stateChanges).toEqual([]);
          expect(hostEvents).toContainEqual(expect.objectContaining({
            type: "stateDelivery",
            withheld: expect.objectContaining({ revision: 2 }),
          }));
        } else {
          expect(stateChanges).toEqual([]);
          expect(await t.adapter.getState()).toEqual(remoteState("host-interaction-newer"));
        }
      } finally {
        t.adapter.dispose();
      }
    },
  );

  it("N1: every takeback control reaches the seat's own loopback socket with no target", async () => {
    const t = await nativeTable();
    try {
      await t.p1.simulateData({ type: "request_takeback" });
      await t.p1.simulateData({ type: "respond_takeback", approve: true });
      await t.p1.simulateData({ type: "cancel_takeback" });
      t.adapter.sendRequestTakeback();
      const takebackFrames = (socket: AuditSocket) =>
        socket.sent.filter((m) => ["RequestTakeback", "RespondTakeback", "CancelTakeback"].includes(m.type));
      await vi.waitFor(() => expect(takebackFrames(AuditSocket.sockets[1])).toHaveLength(3));
      expect(takebackFrames(AuditSocket.sockets[1])).toEqual([
        { type: "RequestTakeback" },
        { type: "RespondTakeback", data: { approve: true } },
        { type: "CancelTakeback" },
      ]);
      expect(takebackFrames(AuditSocket.sockets[0])).toEqual([{ type: "RequestTakeback" }]);
      expect(takebackFrames(AuditSocket.sockets[2])).toEqual([]);
    } finally { t.adapter.dispose(); }
  });

  it("N2: a native approval reaches each seat after that seat's restored state", async () => {
    const t = await nativeTable();
    try {
      const [s0, s1, s2] = AuditSocket.sockets;
      s0.frame("StateWithheld", { full_key: t.fullKey, state_revision: 2, withheld: { type: "StateUpdate" }, reason: "too large" });
      t.stateUpdate(s1, 2, remoteState("revision 2"));
      t.stateUpdate(s2, 2, remoteState("revision 2"));
      await vi.waitFor(() => expect(t.events).toContainEqual({ type: "stateDelivery", withheld: expect.objectContaining({ revision: 2 }) }));
      const p1Mark = t.p1.sent.length;
      const p2Mark = t.p2.sent.length;
      const hostMark = t.events.length;
      const approved = { resolution: "approved", resolved_by: 1 };
      for (const s of [s0, s1]) {
        t.stateUpdate(s, 3, remoteState("restored"));
        s.frame("TakebackResolved", approved);
      }
      await flushPromises(40);
      expect(typesOf(await framesAfter(t.p1, p1Mark))).not.toContain("takeback_resolved");
      t.stateUpdate(s2, 3, remoteState("restored"));
      s2.frame("TakebackResolved", approved);
      await vi.waitFor(async () => expect(typesOf(await framesAfter(t.p2, p2Mark))).toContain("takeback_resolved"));
      await flushPromises(40);
      const p1Frames = await framesAfter(t.p1, p1Mark);
      expect(ordered(p1Frames, ["state_update", "takeback_resolved"])).toEqual(["state_update", "takeback_resolved"]);
      expect(p1Frames).toContainEqual(expect.objectContaining({ type: "state_update", revision: 3 }));
      expect(p1Frames).toContainEqual(expect.objectContaining({ type: "takeback_resolved", resolution: "approved", resolvedBy: 1 }));
      expect(ordered(await framesAfter(t.p2, p2Mark), ["takeback_resolved"])).toEqual(["takeback_resolved"]);
      const hostEvents = t.events.slice(hostMark);
      expect(ordered(hostEvents, ["stateDelivery", "stateChanged", "takebackResolved"]))
        .toEqual(["stateDelivery", "stateChanged", "takebackResolved"]);
      expect(hostEvents).toContainEqual({ type: "stateDelivery", withheld: null });
    } finally { t.adapter.dispose(); }
  });

  it("N3: a native withdrawal precedes the concession's state, and a refusal reaches only its seat", async () => {
    const t = await nativeTable();
    try {
      const sockets = AuditSocket.sockets.slice(0, 3);
      const p1Mark = t.p1.sent.length;
      const p2Mark = t.p2.sent.length;
      for (const s of sockets) s.frame("TakebackResolved", { resolution: "withdrawn", resolved_by: 2 });
      for (const s of sockets) t.stateUpdate(s, 2, remoteState("after the concession"));
      await vi.waitFor(async () => expect(typesOf(await framesAfter(t.p1, p1Mark))).toContain("state_update"));
      const p1Frames = await framesAfter(t.p1, p1Mark);
      expect(ordered(p1Frames, ["takeback_resolved", "state_update"])).toEqual(["takeback_resolved", "state_update"]);
      expect(p1Frames).toContainEqual(expect.objectContaining({ type: "takeback_resolved", resolution: "withdrawn", resolvedBy: 2 }));

      sockets[1].frame("RequestRejected", { reason: "r" });
      await vi.waitFor(async () => expect(await framesAfter(t.p1, p1Mark)).toContainEqual(
        expect.objectContaining({ type: "request_rejected", reason: "r" }),
      ));
      sockets[0].frame("RequestRejected", { reason: "host refusal" });
      await vi.waitFor(() => expect(t.events).toContainEqual({ type: "requestRejected", reason: "host refusal" }));
      expect(typesOf(await framesAfter(t.p2, p2Mark))).not.toContain("request_rejected");
    } finally { t.adapter.dispose(); }
  });

  it("N4: a returning native seat hears the server's replay of the open vote after its ack", async () => {
    const t = await nativeTable();
    try {
      const token = await playerToken(t.p1);
      t.p1.simulateClose();
      await vi.waitFor(() => expect(AuditSocket.sockets[1].readyState).toBe(3));
      const reconnecting = joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
      const returned = await t.reattachSeat(3, 1, remoteState("returning seat"));
      returned.frame("TakebackRequested", { requester: 0, requester_name: "Host", voters: [1, 2] });
      const back = await reconnecting;
      await vi.waitFor(async () => expect(typesOf(await back.getSentMessages())).toContain("takeback_requested"));
      const frames = await back.getSentMessages();
      expect(ordered(frames, ["reconnect_ack", "takeback_requested"])).toEqual(["reconnect_ack", "takeback_requested"]);
      expect(frames).toContainEqual(expect.objectContaining({
        type: "takeback_requested", requester: 0, requesterName: "Host", voters: [1, 2],
      }));
    } finally { t.adapter.dispose(); }
  });

  it.each([
    ["TakebackRequested", { requester: 0, requester_name: "Host", voters: [1, 2] }, "takeback_requested"],
    ["TakebackResolved", { resolution: "cancelled", resolved_by: 0 }, "takeback_resolved"],
    ["RequestRejected", { reason: "stale refusal" }, "request_rejected"],
  ] as const)(
    "N4b: a native %s held behind a revision does not outlive the seat's suspended attachment",
    async (frame, data, wireType) => {
      const t = await nativeTable();
      try {
        const [s0, s1, s2] = AuditSocket.sockets;
        const token = await playerToken(t.p1);
        // Seat 2 withholds its report of revision 2, so seat 1's notice waits behind it.
        t.stateUpdate(s0, 2, remoteState("revision 2"));
        t.stateUpdate(s1, 2, remoteState("revision 2"));
        await flushPromises(20);
        s1.frame(frame, data);
        t.p1.simulateClose();
        await vi.waitFor(() => expect(s1.readyState).toBe(3));
        s0.frame("TakebackResolved", { resolution: "cancelled", resolved_by: 0 });
        const reconnecting = joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
        await t.reattachSeat(3, 2, remoteState("revision 2"));
        const back = await reconnecting;
        await vi.waitFor(async () => expect(typesOf(await back.getSentMessages())).toContain("reconnect_ack"));
        t.stateUpdate(s2, 2, remoteState("revision 2"));
        await vi.waitFor(() => expect(t.events).toContainEqual({ type: "takebackResolved", resolution: "cancelled", resolvedBy: 0 }));
        await flushPromises(40);
        expect(typesOf(await back.getSentMessages())).not.toContain(wireType);
      } finally { t.adapter.dispose(); }
    },
  );

  it("N4c: a held native notice reaches a still-connected seat whose loopback a concession reconcile replaced", async () => {
    const t = await nativeTable();
    try {
      const [s0, s1, s2] = AuditSocket.sockets;
      const bridge = (t.adapter as unknown as {
        nativeBridge: { reconcileConcede: (playerId: number) => Promise<unknown> };
      }).nativeBridge;
      t.stateUpdate(s0, 2, remoteState("revision 2"));
      t.stateUpdate(s1, 2, remoteState("revision 2"));
      await flushPromises(20);
      const p1Mark = t.p1.sent.length;
      s1.frame("TakebackResolved", { resolution: "cancelled", resolved_by: 0 });
      s0.frame("TakebackResolved", { resolution: "cancelled", resolved_by: 0 });
      const reconciling = bridge.reconcileConcede(1);
      await t.reattachSeat(3, 2, remoteState("revision 2"));
      await reconciling;
      expect(s1.readyState).toBe(3);
      t.stateUpdate(s2, 2, remoteState("revision 2"));
      await vi.waitFor(() => expect(t.events).toContainEqual({ type: "takebackResolved", resolution: "cancelled", resolvedBy: 0 }));
      await vi.waitFor(async () => expect(await framesAfter(t.p1, p1Mark)).toContainEqual(
        expect.objectContaining({ type: "takeback_resolved", resolution: "cancelled", resolvedBy: 0 }),
      ));
    } finally { t.adapter.dispose(); }
  });

  it("N4d: a returning native seat hears a vote replay held behind a revision it reattached at", async () => {
    const t = await nativeTable();
    try {
      const [s0, s1, s2] = AuditSocket.sockets;
      const token = await playerToken(t.p1);
      t.stateUpdate(s0, 2, remoteState("revision 2"));
      t.stateUpdate(s1, 2, remoteState("revision 2"));
      await flushPromises(20);
      t.p1.simulateClose();
      await vi.waitFor(() => expect(s1.readyState).toBe(3));
      const reconnecting = joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
      const returned = await t.reattachSeat(3, 2, remoteState("revision 2"));
      returned.frame("TakebackRequested", { requester: 0, requester_name: "Host", voters: [1, 2] });
      const back = await reconnecting;
      await vi.waitFor(async () => expect(typesOf(await back.getSentMessages())).toContain("reconnect_ack"));
      await flushPromises(40);
      expect(typesOf(await back.getSentMessages())).not.toContain("takeback_requested");
      t.stateUpdate(s2, 2, remoteState("revision 2"));
      await vi.waitFor(async () => expect(await back.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "takeback_requested", requester: 0, requesterName: "Host", voters: [1, 2],
      })));
    } finally { t.adapter.dispose(); }
  });

  it("N5: a native approval restores a closed state-based loser, holds it away from the server, and replays the next vote", async () => {
    const t = await nativeTable();
    try {
      const token = await playerToken(t.p1);
      const host = internals(t.adapter);
      const boltLoss = { ...remoteState("after the Bolt"), eliminated_players: [1] } as unknown as GameState;
      for (const s of t.live()) t.stateUpdate(s, 2, boltLoss);
      await flushPromises(30);
      t.p1.simulateClose();
      await vi.waitFor(() => expect(AuditSocket.sockets[1].readyState).toBe(3));
      const conceding = t.adapter.concedeDisconnected(1);
      const reattached = await t.reattachSeat(3, 2, boltLoss);
      await vi.waitFor(() => expect(reattached.sent.filter((m) => m.type === "Action")).toHaveLength(1));
      for (const s of t.live()) t.stateUpdate(s, 3, { ...boltLoss, label: "no-op concession" } as unknown as GameState);
      await conceding;
      expect(host.eliminatedSeats.has(1)).toBe(true);
      expect(host.nativeBridge.isGuestAttached(1)).toBe(true);

      const p2Mark = t.p2.sent.length;
      const restored = { ...remoteState("before the Bolt"), eliminated_players: [] } as unknown as GameState;
      for (const s of t.live()) t.stateUpdate(s, 4, restored);
      AuditSocket.sockets[0].frame("TakebackResolved", { resolution: "approved", resolved_by: 2 });
      await vi.waitFor(() => expect(t.events).toContainEqual({ type: "takebackResolved", resolution: "approved", resolvedBy: 2 }));
      expect(host.eliminatedSeats.has(1)).toBe(false);
      expect(host.disconnectedSeats.has(1)).toBe(true);
      expect(host.nativeBridge.isGuestAttached(1)).toBe(false);
      const p2Frames = await framesAfter(t.p2, p2Mark);
      expect(p2Frames).toContainEqual(expect.objectContaining({ type: "player_disconnected", playerId: 1 }));
      expect(typesOf(p2Frames)).toContain("game_paused");

      AuditSocket.sockets[0].frame("TakebackRequested", { requester: 0, requester_name: "Host", voters: [1, 2] });
      await vi.waitFor(() => expect(t.events).toContainEqual(expect.objectContaining({ type: "takebackRequested", requester: 0 })));
      const socketCount = AuditSocket.sockets.length;
      const reconnecting = joinGuest(t.emitConnection, { type: "reconnect", playerToken: token });
      const returned = await t.reattachSeat(socketCount, 4, restored);
      returned.frame("TakebackRequested", { requester: 0, requester_name: "Host", voters: [1, 2] });
      const back = await reconnecting;
      await vi.waitFor(async () => expect(typesOf(await back.getSentMessages())).toContain("takeback_requested"));
      expect(ordered(await back.getSentMessages(), ["reconnect_ack", "takeback_requested"]))
        .toEqual(["reconnect_ack", "takeback_requested"]);
    } finally { t.adapter.dispose(); }
  });

  it("G1: a guest sends takeback controls only once authenticated and emits the host's notices", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    const controls = async () => ordered(await conn.getSentMessages(), ["request_takeback", "respond_takeback", "cancel_takeback"]);
    await guest.initialize();
    guest.sendRequestTakeback();
    guest.sendRespondTakeback(false);
    guest.sendCancelTakeback();
    await flushPromises(20);
    expect(await controls()).toEqual([]);

    await conn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      state: remoteState("setup"),
      events: [],
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await guest.initializeGame();
    guest.sendRequestTakeback();
    guest.sendRespondTakeback(false);
    guest.sendCancelTakeback();
    await vi.waitFor(async () => expect(await controls()).toHaveLength(3));
    const sent = (await conn.getSentMessages()) as Frame[];
    expect(sent).toContainEqual(expect.objectContaining({ type: "respond_takeback", approve: false }));
    expect(await controls()).toEqual(["request_takeback", "respond_takeback", "cancel_takeback"]);

    const events: P2PAdapterEvent[] = [];
    guest.onEvent((event) => events.push(event));
    await conn.simulateData({ type: "takeback_requested", requester: 1, requesterName: "guest-one", voters: [0] });
    await conn.simulateData({ type: "takeback_resolved", resolution: "withdrawn", resolvedBy: 1 });
    await conn.simulateData({ type: "request_rejected", reason: "No takeback request is pending" });
    await vi.waitFor(() => expect(ordered(events, ["takebackRequested", "takebackResolved", "requestRejected"])).toHaveLength(3));
    expect(events.filter((event) => ["takebackRequested", "takebackResolved", "requestRejected"].includes(event.type))).toEqual([
      { type: "takebackRequested", requester: 1, requesterName: "guest-one", voters: [0] },
      { type: "takebackResolved", resolution: "withdrawn", resolvedBy: 1 },
      { type: "requestRejected", reason: "No takeback request is pending" },
    ]);
    guest.dispose();
  });

  it("A2: a guest marks its reconnect_ack as a bootstrap before the replayed vote", async () => {
    const { peer } = createFakePeer();
    const conn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as Peer,
      "host-peer",
      conn as unknown as DataConnection,
    );
    await guest.initialize();
    const events: P2PAdapterEvent[] = [];
    guest.onEvent((event) => events.push(event));
    await conn.simulateData({
      type: "reconnect_ack",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      revision: 7,
      state: remoteState("resumed"),
      legalActions: [],
      autoPassRecommended: false,
      manaPaymentShortcutActions: [],
    });
    await conn.simulateData({ type: "takeback_requested", requester: 0, requesterName: "Host", voters: [1, 2] });
    await vi.waitFor(() => expect(ordered(events, ["takebackRequested"])).toHaveLength(1));
    expect(ordered(events, ["bootstrapDelivered", "takebackRequested"])).toEqual(["bootstrapDelivered", "takebackRequested"]);
    guest.dispose();
  });
});

const neoOracle = "9d9b52b2-2edc-4f7f-a8d9-e024b1398847";
const neoPrinting = "a11a33ae-e7fa-4bd4-8cd8-3a3239a29bcc";
const neoFront = "The Restoration of Eiganjo";
const neoBack = "Architect of Restoration";
const squallOracle = "e2348e0e-eeca-47b5-9417-bf4470ec29bb";
const witnessOracle = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
const squallName = "Squall, SeeD Mercenary";
const witnessName = "Eternal Witness";
const foilCatalog = [
  { oracle: neoOracle, id: neoPrinting, set: "neo", collector: "34", path: "a/1", names: [neoFront, neoBack], query: "1783923920" },
  { oracle: squallOracle, id: "51df7137-8bfc-4140-b436-88834bd78b73", set: "fin", collector: "547", path: "5/1", names: [squallName], query: "1783906439" },
  { oracle: witnessOracle, id: "39704000-65d3-4d39-849e-a3b617376bbc", set: "cmm", collector: "286", path: "3/9", names: [witnessName], query: "1783915632" },
];
function exactFoilUrl(index: number, back: boolean) {
  const row = foilCatalog[index];
  return `https://cards.scryfall.io/normal/${back ? "back" : "front"}/${row.path}/${row.id}.jpg?${row.query}`;
}

function resolvedFinish(expected: "standard" | "surge" | null): CardPrinting["resolved_finish"] {
  return expected === null ? "nonfoil" : { foil: expected };
}

function projectedFoils() {
  // Use the same displayed name on both NEO faces to isolate the grouping
  // key's face identity from its existing name and characteristics.
  const specs = [
    [0, 1, { foil: 7 }, null], [0, 1, undefined, null],
    [0, 0, { foil: "future-treatment" }, "standard"], [0, 0, { foil: "standard" }, "standard"],
    [1, 0, { foil: "surge" }, "surge"], [2, 0, undefined, null], [0, 0, "nonfoil", null],
  ] as const;
  return specs.map(([index, face, finish, expected], offset) => {
    const row = foilCatalog[index];
    // The engine projects `resolved_finish` from the retained raw value.
    const printing: CardPrinting = {
      set_code: row.set, collector_number: row.collector,
      ...(finish === undefined ? {} : { finish, resolved_finish: resolvedFinish(expected) }),
    };
    return {
      expected, url: exactFoilUrl(index, face === 1),
      object: buildGameObject({
        id: 401 + offset, name: row.names[0], printing,
        printed_ref: { oracle_id: row.oracle, face_name: row.names[face] },
      }),
    };
  });
}

async function assertReceivedFoilReaders(state: GameState, fixtures: ReturnType<typeof projectedFoils>) {
  const [{ CardImage }, { groupByName }] = await Promise.all([
    import("../../components/card/CardImage"), import("../../viewmodel/battlefieldProps"),
  ]);
  const before = JSON.stringify(state);
  const adopted = fixtures.map(({ object }) => state.objects[object.id]);
  const printings = adopted.map((object) => object.printing);
  expect(adopted.map(({ id, printed_ref, printing }) => ({ id, printed_ref, printing }))).toEqual(fixtures.map(
    ({ object: { id, printed_ref, printing } }) => ({ id, printed_ref, printing }),
  ));
  expect(groupByName(adopted, undefined, undefined, undefined, true).map((group) => group.ids)).toEqual([
    [401, 402], [403, 404], [405], [406], [407],
  ]);

  const original = usePreferencesStore.getState();
  usePreferencesStore.setState({ showOwnerPrintings: true, language: "en" });
  const response = (input: string) => {
    const faces = (i: number) => foilCatalog[i].names.map((_, face) => ({ normal: exactFoilUrl(i, face === 1) }));
    if (input.includes("scryfall-printings-singletons")) return Response.json({});
    const printings = printingsFixtureResponse(Object.fromEntries(foilCatalog.map((row, i) => [row.oracle, [{
      id: row.id, set: row.set, set_name: row.set, collector_number: row.collector, faces: faces(i),
      released_at: "2022-02-18", border_color: "black", frame_effects: [], full_art: false,
    }]])), input);
    if (printings) return printings;
    if (input.includes("scryfall-data")) {
      return Response.json(Object.fromEntries(foilCatalog.map((row, i) => [row.oracle, {
        oracle_id: row.oracle, name: row.names[0], face_names: row.names.map((name) => name.toLowerCase()),
        layout: row.names.length === 1 ? "normal" : "transform", faces: faces(i),
        mana_cost: "", cmc: 2, type_line: "", colors: [], color_identity: [], keywords: [],
      }])));
    }
    return new Response(null, { status: 404 });
  };
  const fetch = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => response(String(input)));
  try {
    const { container } = render(React.createElement(React.Fragment, null, ...adopted.map((object) =>
      React.createElement(CardImage, {
        key: object.id, cardName: object.name, ownerPrinting: object.printing, ownerPrintedRef: object.printed_ref,
      }),
    )));
    const images = () => [...container.querySelectorAll("img")];
    await waitFor(() => expect(images().map((node) => node.getAttribute("src"))).toEqual(fixtures.map(({ url }) => url)));
    for (const [index, node] of images().entries()) {
      expect(node.nextElementSibling?.hasAttribute("data-card-foil") ?? false).toBe(false);
      Object.defineProperties(node, {
        decode: { value: undefined },
        currentSrc: { value: fixtures[index].url }, complete: { value: true },
        naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
      });
      fireEvent.load(node);
      expect(node.nextElementSibling?.getAttribute("data-card-foil") ?? null).toBe(fixtures[index].expected);
    }
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(container.querySelector("[data-card-foil]")).toBeNull();
    expect(JSON.stringify(state)).toBe(before);
    adopted.forEach((object, index) => {
      expect(state.objects[object.id]).toBe(object);
      expect(object.printing).toBe(printings[index]);
      expect(Object.hasOwn(object.printing!, "finish")).toBe(Object.hasOwn(fixtures[index].object.printing!, "finish"));
      expect(object.printing?.finish).toEqual(fixtures[index].object.printing?.finish);
    });
  } finally {
    cleanup();
    fetch.mockRestore();
    usePreferencesStore.setState(original);
  }
}

it("reads but preserves projected finishes received in the guest's admitted setup", async () => {
  const { peer } = createFakePeer();
  const conn = new FakeDataConnection();
  const guest = new P2PGuestAdapter(
    { player: { main_deck: [], sideboard: [] } }, peer as unknown as Peer,
    "host-peer", conn as unknown as DataConnection,
  );
  const fixtures = projectedFoils();
  try {
    await guest.initialize();
    await conn.simulateData({
      type: "game_setup", wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1, playerToken: "foil-guest", events: [], legalActions: [], autoPassRecommended: false,
      state: { ...remoteState("foil-setup"), objects: Object.fromEntries(fixtures.map(({ object }) => [object.id, object])) },
    });
    await guest.initializeGame();
    const snapshot = await guest.getSnapshot();
    expect(snapshot.seq).toBeGreaterThan(0);
    expect(Object.keys(snapshot.state.objects)).toEqual(fixtures.map(({ object }) => String(object.id)));
    await assertReceivedFoilReaders(snapshot.state, fixtures);
  } finally {
    guest.dispose();
  }
});

describe("P2PHostAdapter — a saying's owed AI turn across a pause (browser host)", () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  const fourSeatFormat: FormatConfig = {
    format: "FreeForAll",
    starting_life: 20,
    min_players: 2,
    max_players: 4,
    deck_size: { type: "Minimum", data: 60 },
    singleton: false,
    command_zone: false,
    commander_damage_threshold: null,
    range_of_influence: null,
    team_based: false,
    uses_commander: false,
    allow_debug_actions: false,
  } as unknown as FormatConfig;

  /** The host, two joined guests, and an AI in seat 3. */
  async function fourSeatTable() {
    const { adapter, emitConnection } = makeHost(4);
    await adapter.initialize();
    mocks.applySeatMutation.mockResolvedValueOnce({
      state: {
        seats: [
          { type: "HostHuman" },
          { type: "WaitingHuman" },
          { type: "WaitingHuman" },
          { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } },
        ],
        tokens: ["host", "", "", ""],
        format: fourSeatFormat,
        gameStarted: false,
      },
      delta: {
        mutatedSeats: [3],
        invalidatedTokens: [],
        removedAi: [],
        newAi: [[3, "Medium", { main_deck: [], sideboard: [], commander: [] }]],
        renumbering: null,
        nowStarted: false,
      },
    } as never);
    await adapter.applySeatMutation({
      type: "SetKind",
      data: { seatIndex: 3, kind: { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } } },
    });
    const payer = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Plains"], sideboard: [] } } });
    const other = await joinGuest(emitConnection, { type: "guest_deck", deckData: { player: { main_deck: ["Island"], sideboard: [] } } });
    await adapter.initializeGame();
    return { adapter, payer, other };
  }

  it("resumes the AI turn a late saying left owed with its marker, after a later preference that waited for its own reply", async () => {
    const { adapter, payer, other } = await fourSeatTable();
    const guestConn = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      createFakePeer().peer as unknown as Peer,
      "host-peer",
      guestConn as unknown as DataConnection,
    );
    try {
      // Seat 2 is a production guest fed exactly the frames the host sends it.
      await guest.initialize();
      const stateFrames = async (conn: FakeDataConnection) =>
        ((await conn.getSentMessages()) as P2PMessage[]).filter((m) =>
          m.type === "game_setup" || m.type === "state_update" || m.type === "state_withheld");
      let fed = 0;
      const feedGuest = async () => {
        const frames = await stateFrames(other);
        for (const frame of frames.slice(fed)) await guestConn.simulateData(frame);
        fed = frames.length;
      };
      await feedGuest();
      await guest.initializeGame();

      // The engine: once the late saying lapses, Toy Boat is sacrificed and
      // the AI's Blood Artist trigger needs a target; the AI's choice ends it.
      let aiTargetOwed = false;
      mocks.getState.mockImplementation(async () => (aiTargetOwed
        ? {
          ...remoteState("blood artist trigger"),
          waiting_for: { type: "TargetSelection", data: { player: 3 } },
          priority_player: 3,
        }
        : remoteState("priority")) as never);
      mockGetAiActionProposal.mockResolvedValue({
        token: "blood-artist-target",
        semanticOwner: 3,
        actor: 3,
        action: { type: "SelectTargets", data: { targets: [{ Player: 1 }] } },
      });
      mocks.submitAiActionProposal.mockImplementation(async () => {
        aiTargetOwed = false;
        return { status: "applied", result: { events: [], log_entries: [] } };
      });
      const sayingApplied = deferred<{ events: [] }>();
      const preferenceApplied = deferred<{ events: [] }>();
      mockSubmitAction
        .mockImplementationOnce(async () => {
          const result = await sayingApplied.promise;
          aiTargetOwed = true;
          return result;
        })
        .mockImplementationOnce(async () => preferenceApplied.promise);

      // Both commands are admitted while the table runs: the payer's last
      // saying (late), and the other guest's priority-passing preference.
      const sendingSaying = payer.simulateData({
        type: "action",
        senderPlayerId: 1,
        action: { type: "SayPhrase", data: { payment: 7, seq: 2, at_ms: 1, report: "Saying" } },
      });
      await vi.waitFor(() => expect(mockSubmitAction).toHaveBeenCalledTimes(1));
      const preference = guest.submitAction({ type: "SetPhaseStops", data: { stops: [] } }, 2);
      let preferenceSettled = false;
      void preference.then(() => { preferenceSettled = true; }, () => { preferenceSettled = true; });
      const requestId = await lastRequestId(guestConn, "action");
      const preferenceFrame = ((await guestConn.getSentMessages()) as P2PMessage[])
        .find((frame) => frame.type === "action" && frame.requestId === requestId);
      const sendingPreference = other.simulateData(preferenceFrame);
      await vi.waitFor(() => expect(mockSubmitAction).toHaveBeenCalledTimes(2));

      // The host pauses while both are in flight.
      adapter.requestPause();

      // The saying commits first and is published as a spoken transaction.
      sayingApplied.resolve({ events: [] });
      await sendingSaying;
      await vi.waitFor(async () => expect((await stateFrames(other)).slice(-1)[0])
        .toMatchObject({ type: "state_update", saying: true }));
      await feedGuest();
      await flushPromises(20);
      expect(preferenceSettled).toBe(false);

      // The preference is published last, on its own reply.
      preferenceApplied.resolve({ events: [] });
      await sendingPreference;
      await vi.waitFor(async () => expect((await stateFrames(other)).slice(-1)[0])
        .toMatchObject({ type: "state_update", requestId }));
      expect((await stateFrames(other)).slice(-1)[0]).not.toHaveProperty("saying");
      await feedGuest();
      await vi.waitFor(() => expect(preferenceSettled).toBe(true));
      // Nothing drove the engine while paused.
      expect(mocks.submitAiActionProposal).not.toHaveBeenCalled();

      // Resume: the AI's owed choice goes out still marked as following the
      // saying, even though the preference was the last command published.
      const before = (await stateFrames(payer)).length;
      adapter.requestResume();
      await vi.waitFor(() => expect(mocks.submitAiActionProposal).toHaveBeenCalledTimes(1));
      await vi.waitFor(async () => expect((await stateFrames(payer)).length).toBe(before + 1));
      expect((await stateFrames(payer)).slice(-1)[0]).toMatchObject({ type: "state_update", saying: true });
      await vi.waitFor(async () => expect((await stateFrames(other)).slice(-1)[0])
        .toMatchObject({ type: "state_update", saying: true }));
      expect((await stateFrames(other)).slice(-1)[0]).not.toHaveProperty("requestId");
      await feedGuest();
      // The AI's marked update settled nothing new: the preference kept the
      // answer of its own reply.
      await expect(preference).resolves.toMatchObject({ events: [] });
    } finally {
      guest.dispose();
      adapter.dispose();
    }
  });
});

describe("browser-hosted 2HG AI teammate attack scheduling (CR 805.10b)", () => {
  async function started2HGHostWithAiTeammate() {
    const { adapter } = makeHost(4, 5_000, twoHeadedGiantConfig());
    await adapter.initialize();
    await adapter.applySeatMutation({
      type: "SetKind",
      data: {
        seatIndex: 1,
        kind: { type: "Ai", data: { difficulty: "Medium", deck: { type: "Random" } } },
      },
    } as never);
    await adapter.initializeGame();
    (mocks.getAiActionProposal as ReturnType<typeof vi.fn>).mockReset();
    mocks.submitAiActionProposal.mockClear();
    (mocks.getState as ReturnType<typeof vi.fn>).mockReset();
    return adapter;
  }

  it("requests and applies the AI teammate's attack proposal on a prompt parked on human P0", async () => {
    const adapter = await started2HGHostWithAiTeammate();
    const attackParked = {
      waiting_for: {
        type: "DeclareAttackers",
        data: { player: 0, valid_attacker_ids: [11] },
      },
      priority_player: 0,
      derived: {
        declare_attackers_decision_bindings: [
          { semantic_owner: 0, authorized_actor: 0 },
          { semantic_owner: 1, authorized_actor: 1 },
        ],
      },
    };
    let aiActed = false;
    (mocks.getState as ReturnType<typeof vi.fn>).mockImplementation(async () =>
      aiActed
        ? { waiting_for: { type: "Priority", data: { player: 0 } }, priority_player: 0 }
        : attackParked,
    );
    mockGetAiActionProposal.mockResolvedValueOnce({
      token: "proposal-attack",
      semanticOwner: 1,
      actor: 1,
      action: { type: "DeclareAttackers", data: { attacks: [[11, 2]], bands: [] } },
    });
    (mocks.submitAiActionProposal as ReturnType<typeof vi.fn>).mockImplementationOnce(async () => {
      aiActed = true;
      return { status: "applied", result: { events: [], log_entries: [] } };
    });

    await adapter.submitAction({ type: "PassPriority" } as never, 0);

    // Revert-probe target: without the attack-bindings branch the parked
    // human idles the loop (actor resolves to seat 0, a human) and no
    // proposal is requested → both assertions fail.
    expect(mockGetAiActionProposal).toHaveBeenCalledWith("Medium", 1);
    expect(mocks.submitAiActionProposal).toHaveBeenCalledWith(
      expect.objectContaining({ token: "proposal-attack" }),
    );
  });
});
