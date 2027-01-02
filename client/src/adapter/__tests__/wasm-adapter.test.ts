import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { onTestFinished, describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import digChoiceFixture from "../../../../fixtures/adapter-contract/waiting_for_dig_choice.json";
import {
  WasmAdapter,
  createHostSessionOwner,
  getHostAdapter,
  getSharedAdapter,
  subscribeSharedCardDbReady,
} from "../wasm-adapter";
import { EngineWorkerClient } from "../engine-worker-client";
import type {
  InteractionChoiceId,
  InteractionId,
  InteractionPreview,
  InteractionPreviewRequest,
} from "../generated/interaction";
import type {
  AiActionProposal,
  AiDecisionDiagnosticReceipt,
  EngineAdapter,
  GameAction,
  GameEvent,
  GameState,
  InteractionSubmission,
  LocalResumeExecution,
  LocalResumePreferences,
  SubmitResult,
  WaitingFor,
} from "../types";
import { AdapterError, AdapterErrorCode } from "../types";
import { EngineRestoreRefusal } from "../restore-refusal";
import {
  STATE_CODEC_DECODE_TIMEOUT_MS,
  StateCodecLifecycleError,
  StateCodecRuntime,
} from "../state-codec-runtime";
import type { EngineModule } from "../engine-queries";
import { PLAYER_ID } from "../../constants/game";
import { mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState, buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory";
import { expectDerivedResult, resultDerivedSequences } from "./resultRecordFixtures";

const ensureWasmInit = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
const resumeRestoredGameState = vi.hoisted(() => vi.fn());
const resumeMultiplayerHostState = vi.hoisted(() => vi.fn());
const previewInteractionJs = vi.hoisted(() => vi.fn());
const fallbackWasm = vi.hoisted(() => ({
  init: vi.fn().mockResolvedValue(undefined),
  initializeGame: vi.fn().mockReturnValue({ events: [], log_entries: [] }),
}));
const fallbackSubmitInteraction = vi.hoisted(() => vi.fn());
const fallbackPreviewManaPayment = vi.hoisted(() => vi.fn());
const initializeMultiplayerHostGameJs = vi.hoisted(() =>
  vi.fn().mockReturnValue({ events: [], log_entries: [] }),
);
const getGameStateJs = vi.hoisted(() => vi.fn());
const localGamePositionJs = vi.hoisted(() => vi.fn().mockReturnValue(null));
const captureLocalCheckpointJs = vi.hoisted(() => vi.fn());
const eligibleLocalCheckpointsJs = vi.hoisted(() => vi.fn());
const importGameStateJs = vi.hoisted(() => vi.fn());
const restoreGameStateJs = vi.hoisted(() => vi.fn());
const undoToCheckpointJs = vi.hoisted(() => vi.fn());
const restoreTurnCheckpointJs = vi.hoisted(() => vi.fn());
const isLocalUndoStepJs = vi.hoisted(() => vi.fn());
const submitActionJs = vi.hoisted(() => vi.fn());
const driveContestJs = vi.hoisted(() => vi.fn());
const getLegalActionsJs = vi.hoisted(() => vi.fn());
const getLegalActionsForViewerJs = vi.hoisted(() => vi.fn());
const getViewerTransitionSnapshotJs = vi.hoisted(() => vi.fn());
const getFilteredGameStateJs = vi.hoisted(() => vi.fn());
const getViewerSnapshotJs = vi.hoisted(() => vi.fn());
const setMultiplayerModeJs = vi.hoisted(() => vi.fn());
const clearGameStateJs = vi.hoisted(() => vi.fn());
const isMultiplayerModeJs = vi.hoisted(() => vi.fn());
const canonicalCardNamesJs = vi.hoisted(() => vi.fn());
const stateCodecDecodeJs = vi.hoisted(() => vi.fn());
const buildLlmDecisionRequestJs = vi.hoisted(() => vi.fn());
const getAiActionProposalFromLlmResponseJs = vi.hoisted(() => vi.fn());

const ensureComboTable = vi.hoisted(() => vi.fn());

vi.mock("../main-thread-engine", () => ({
  ensureWasmInit,
  ensureComboTable,
  ensureCardDatabase: vi.fn().mockResolvedValue(100),
  loadEngineModule: () => import("@wasm/engine"),
}));

vi.mock("@wasm/engine", () => ({
  default: fallbackWasm.init,
  initialize_game: fallbackWasm.initializeGame,
  submit_interaction_js: fallbackSubmitInteraction,
  preview_mana_payment_js: fallbackPreviewManaPayment,
  resume_restored_game_state: resumeRestoredGameState,
  resume_multiplayer_host_state: resumeMultiplayerHostState,
  preview_interaction_js: previewInteractionJs,
  initialize_multiplayer_host_game: initializeMultiplayerHostGameJs,
  get_game_state: getGameStateJs,
  local_game_position: localGamePositionJs,
  capture_local_checkpoint: captureLocalCheckpointJs,
  eligible_local_checkpoints: eligibleLocalCheckpointsJs,
  restore_game_state: restoreGameStateJs,
  import_game_state: importGameStateJs,
  undo_to_checkpoint: undoToCheckpointJs,
  restore_turn_checkpoint: restoreTurnCheckpointJs,
  is_local_undo_step: isLocalUndoStepJs,
  submit_action: submitActionJs,
  drive_contest_js: driveContestJs,
  get_legal_actions_js: getLegalActionsJs,
  get_legal_actions_for_viewer_js: getLegalActionsForViewerJs,
  get_viewer_transition_snapshot_js: getViewerTransitionSnapshotJs,
  get_filtered_game_state: getFilteredGameStateJs,
  get_viewer_snapshot_js: getViewerSnapshotJs,
  set_multiplayer_mode: setMultiplayerModeJs,
  clear_game_state: clearGameStateJs,
  is_multiplayer_mode: isMultiplayerModeJs,
  canonicalCardNames: canonicalCardNamesJs,
  state_codec_decode: stateCodecDecodeJs,
  buildLlmDecisionRequest: buildLlmDecisionRequestJs,
  getAiActionProposalFromLlmResponse: getAiActionProposalFromLlmResponseJs,
}));

// Mock EngineWorkerClient to avoid actual Worker creation in tests
const mockWorkerClient = {
  initialize: vi.fn().mockResolvedValue(undefined),
  initializeMultiplayerHostGame: vi.fn().mockResolvedValue({ events: [] }),
  loadCardDb: vi.fn().mockResolvedValue(100),
  loadCardDbFromUrl: vi.fn().mockResolvedValue(100),
  buildAiCardSubset: vi.fn(),
  evaluateDeckCompatibility: vi
    .fn()
    .mockResolvedValue({
      standard: { compatible: true, reasons: [] },
      color_distribution: [],
    }),
  estimateBracketForDeck: vi.fn().mockResolvedValue(null),
  deckSignalsForDeck: vi.fn().mockResolvedValue(null),
  evaluateDeckFormatGate: vi.fn().mockResolvedValue({ compatible: true, reasons: [] }),
  checkDeckPrintingsBounds: vi.fn().mockResolvedValue(undefined),
  customFormatFromLobbyConfig: vi.fn().mockResolvedValue({ label: "My Format" }),
  formatConfigForCustomRules: vi.fn().mockResolvedValue({ format: "Custom:0" }),
  getCardFaceData: vi.fn().mockResolvedValue({ name: "Lightning Bolt" }),
  getCardParseDetails: vi.fn().mockResolvedValue([{ category: "ability" }]),
  getCardRulings: vi.fn().mockResolvedValue([{ date: "2020-01-01", text: "Test" }]),
  canonicalCardNames: vi.fn().mockResolvedValue([]),
  openStateCodec: vi.fn().mockResolvedValue(1),
  decodeStateCodec: vi.fn().mockResolvedValue({ kind: "decoded", json: "{}" }),
  closeStateCodec: vi.fn().mockResolvedValue(undefined),
  query: vi.fn().mockResolvedValue("answer"),
  initializeGame: vi
    .fn()
    .mockResolvedValue({ events: [{ type: "GameStarted" }], log_entries: [] }),
  submitAction: vi
    .fn()
    .mockResolvedValue({ events: [], log_entries: [] } as SubmitResult),
  submitInteraction: vi.fn().mockResolvedValue({ events: [], log_entries: [] } as SubmitResult),
  previewManaPayment: vi.fn().mockResolvedValue([]),
  previewInteraction: vi.fn(),
  resolveAll: vi.fn().mockResolvedValue({ items_resolved: 0 }),
  getAiActionProposal: vi.fn(),
  getAiActionProposalWithDiagnostics: vi.fn(),
  getAiTacticalActionProposal: vi.fn(),
  getAiTacticalActionProposalWithDiagnostics: vi.fn(),
  getAiActionProposalFromScores: vi.fn(),
  getAiActionProposalFromScoresWithDiagnostics: vi.fn(),
  getAiScoredCandidates: vi.fn(),
  submitAiActionProposal: vi.fn(),
  buildLlmDecisionRequest: vi.fn(),
  getAiActionProposalFromLlmResponse: vi.fn(),
  getState: vi.fn().mockResolvedValue(buildGameState({
    turn_number: 1,
    phase: "Untap",
  })),
  getLegalActions: vi.fn().mockResolvedValue({ actions: [], autoPassRecommended: false }),
  getSnapshot: vi.fn(),
  getFilteredState: vi.fn(),
  getViewerSnapshot: vi.fn(),
  getViewerTransitionSnapshot: vi.fn(),
  exportState: vi.fn().mockResolvedValue("{}"),
  restoreState: vi.fn().mockResolvedValue(undefined),
  resumeRestoredGameState: vi.fn(),
  resumeLocalGame: vi.fn(),
  captureLocalCheckpoint: vi.fn(),
  resumeMultiplayerHostState: vi.fn(),
  setMultiplayerMode: vi.fn().mockResolvedValue(undefined),
  resetGame: vi.fn().mockResolvedValue(undefined),
  applySeatMutation: vi.fn().mockResolvedValue({ state: {}, delta: {} }),
  ping: vi.fn().mockResolvedValue("phase-rs engine ready"),
  takeLastPanic: vi.fn().mockResolvedValue(null),
  dispose: vi.fn(),
};

vi.mock("../engine-worker-client", () => ({
  EngineWorkerClient: vi.fn().mockImplementation(function () {
    return mockWorkerClient;
  }),
}));

describe("WasmAdapter", () => {
  let adapter: WasmAdapter;

  afterEach(() => {
    vi.useRealTimers();
  });

  beforeEach(() => {
    vi.clearAllMocks();
    fallbackWasm.init.mockResolvedValue(undefined);
    ensureComboTable.mockResolvedValue("loaded");
    fallbackWasm.initializeGame.mockReturnValue({ events: [], log_entries: [] });
    initializeMultiplayerHostGameJs.mockReturnValue({
      events: [],
      log_entries: [],
    });
    adapter = new WasmAdapter();
    mockWorkerClient.getState.mockResolvedValue(buildGameState({
      turn_number: 1,
      phase: "Untap",
    }));
    mockWorkerClient.buildAiCardSubset.mockResolvedValue(
      JSON.stringify({ kind: "subset", json: "{}", count: 0 }),
    );
    mockWorkerClient.getAiScoredCandidates.mockResolvedValue([]);
    mockWorkerClient.getAiActionProposal.mockResolvedValue(null);
    mockWorkerClient.getAiActionProposalWithDiagnostics.mockResolvedValue(null);
    mockWorkerClient.getAiActionProposalFromScores.mockResolvedValue(null);
    mockWorkerClient.getAiActionProposalFromScoresWithDiagnostics.mockResolvedValue(null);
    mockWorkerClient.getAiTacticalActionProposal.mockResolvedValue(null);
    mockWorkerClient.getAiTacticalActionProposalWithDiagnostics.mockResolvedValue(null);
    mockWorkerClient.submitAiActionProposal.mockResolvedValue({
      status: "stale",
      reason: "test",
    });
    getGameStateJs.mockReturnValue(buildGameState());
    getLegalActionsJs.mockReturnValue({ actions: [], autoPassRecommended: false });
    getLegalActionsForViewerJs.mockReturnValue({ actions: [], autoPassRecommended: false });
    const restored = {
      presentation: {
        outcome: "noop" as const,
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      },
      snapshot: {
        state: buildGameState({ turn_number: 3, phase: "PreCombatMain" }),
        legalResult: { actions: [], autoPassRecommended: false },
      },
    };
    mockWorkerClient.resumeRestoredGameState.mockResolvedValue(restored);
    mockWorkerClient.resumeMultiplayerHostState.mockResolvedValue(restored);
  });

  describe("AI decision diagnostics", () => {
    const proposal: AiActionProposal = {
      token: "diagnostic-token",
      semanticOwner: 0,
      actor: 0,
      action: { type: "PassPriority" },
    };
    const receipt: AiDecisionDiagnosticReceipt = {
      semanticOwner: 0,
      authorizedActor: 0,
      selectedAction: { type: "PassPriority" },
      status: "direct",
      selectionExplanation: "A direct AI policy selected this action; no scored distribution was used.",
      samplingTemperature: null,
      candidates: [{
        action: { type: "PassPriority" },
        objectName: null,
        details: [],
        rank: null,
        isTopRanked: false,
        isSelected: true,
        score: null,
        weight: null,
        probability: null,
      }],
    };

    it("uses the legacy proposal endpoint while capture is disabled", async () => {
      mockWorkerClient.getAiActionProposal.mockResolvedValue(proposal);
      await adapter.initialize();

      await expect(adapter.getAiActionProposal("Medium", 0)).resolves.toEqual(proposal);

      expect(mockWorkerClient.getAiActionProposal).toHaveBeenCalledWith("Medium", 0);
      expect(mockWorkerClient.getAiActionProposalWithDiagnostics).not.toHaveBeenCalled();
    });

    it("publishes only after apply and retains a rejected proposal for retry", async () => {
      mockWorkerClient.getAiActionProposalWithDiagnostics.mockResolvedValue({ proposal, receipt });
      mockWorkerClient.submitAiActionProposal
        .mockResolvedValueOnce({
          status: "rejected",
          rejection: {
            code: "action_not_allowed",
            disposition: "unavailable",
            message: "That action is not allowed right now.",
            related_object_ids: [7],
          },
        })
        .mockResolvedValueOnce({ status: "applied", result: { events: [], log_entries: [] } });
      await adapter.initialize();
      const listener = vi.fn();
      adapter.setAiDecisionDiagnosticsEnabled(true);
      adapter.subscribeAiDecisionDiagnostics(listener);

      await expect(adapter.getAiActionProposal("Medium", 0)).resolves.toEqual(proposal);
      await expect(adapter.submitAiActionProposal(proposal)).resolves.toMatchObject({
        status: "rejected",
        rejection: { related_object_ids: [7] },
      });
      expect(listener).not.toHaveBeenCalled();

      await expect(adapter.submitAiActionProposal(proposal)).resolves.toMatchObject({ status: "applied" });
      expect(listener).toHaveBeenCalledOnce();
      expect(listener).toHaveBeenCalledWith(receipt);
    });

    it("suppresses stale proposal receipts", async () => {
      mockWorkerClient.getAiActionProposalWithDiagnostics.mockResolvedValue({ proposal, receipt });
      mockWorkerClient.submitAiActionProposal.mockResolvedValue({ status: "stale", reason: "old" });
      await adapter.initialize();
      const listener = vi.fn();
      adapter.setAiDecisionDiagnosticsEnabled(true);
      adapter.subscribeAiDecisionDiagnostics(listener);

      await adapter.getAiActionProposal("Medium", 0);
      await adapter.submitAiActionProposal(proposal);

      expect(listener).not.toHaveBeenCalled();
    });
  });

  it.each([false, true])("uses VeryHard pool scores from a state envelope with diagnostics %s", async (diagnostics) => {
    const proposal: AiActionProposal = {
      token: "scored-token",
      semanticOwner: 0,
      actor: 0,
      action: { type: "PassPriority" },
    };
    const receipt: AiDecisionDiagnosticReceipt = {
      semanticOwner: 0,
      authorizedActor: 0,
      selectedAction: proposal.action,
      status: "direct",
      selectionExplanation: "The authoritative worker selected the scored action.",
      samplingTemperature: null,
      candidates: [],
    };
    const scores = [[proposal.action, 12]];
    mockWorkerClient.getState.mockResolvedValue({
      state: gameStateFactory.priority().build(),
      derived: {},
    });
    mockWorkerClient.getAiScoredCandidates.mockResolvedValue(scores);
    mockWorkerClient.getAiActionProposalFromScores.mockResolvedValue(proposal);
    mockWorkerClient.getAiActionProposalFromScoresWithDiagnostics.mockResolvedValue({ proposal, receipt });
    mockWorkerClient.submitAiActionProposal.mockResolvedValue({
      status: "applied",
      result: { events: [], log_entries: [] },
    });
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await adapter.initialize();
      adapter.cardDbLoaded = true;
      adapter.setAiDecisionDiagnosticsEnabled(diagnostics);
      const listener = vi.fn();
      adapter.subscribeAiDecisionDiagnostics(listener);

      await expect(adapter.getAiActionProposal("VeryHard", 0)).resolves.toEqual(proposal);

      expect(mockWorkerClient.getAiScoredCandidates).toHaveBeenCalledWith("VeryHard", 0, expect.any(Number));
      const selectedEndpoint = diagnostics
        ? mockWorkerClient.getAiActionProposalFromScoresWithDiagnostics
        : mockWorkerClient.getAiActionProposalFromScores;
      const unusedEndpoint = diagnostics
        ? mockWorkerClient.getAiActionProposalFromScores
        : mockWorkerClient.getAiActionProposalFromScoresWithDiagnostics;
      expect(selectedEndpoint).toHaveBeenCalledExactlyOnceWith(JSON.stringify(scores), "VeryHard", 0, expect.any(Number));
      expect(unusedEndpoint).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiActionProposal).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiActionProposalWithDiagnostics).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiTacticalActionProposal).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiTacticalActionProposalWithDiagnostics).not.toHaveBeenCalled();
      expect(warn).not.toHaveBeenCalled();
      expect(listener).not.toHaveBeenCalled();

      await expect(adapter.submitAiActionProposal(proposal)).resolves.toMatchObject({ status: "applied" });
      expect(mockWorkerClient.submitAiActionProposal).toHaveBeenCalledExactlyOnceWith(proposal);
      if (diagnostics) {
        expect(listener).toHaveBeenCalledExactlyOnceWith(receipt);
      } else {
        expect(listener).not.toHaveBeenCalled();
      }
    } finally {
      warn.mockRestore();
    }
  });

  it.each([false, true])("skips VeryHard pool scoring for a non-Priority envelope with diagnostics %s", async (diagnostics) => {
    mockWorkerClient.getState.mockResolvedValue({
      state: gameStateFactory.manaPayment().build(),
      derived: {},
    });
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await adapter.initialize();
      adapter.cardDbLoaded = true;
      adapter.setAiDecisionDiagnosticsEnabled(diagnostics);

      await expect(adapter.getAiActionProposal("VeryHard", 0)).resolves.toBeNull();

      const selectedEndpoint = diagnostics
        ? mockWorkerClient.getAiActionProposalWithDiagnostics
        : mockWorkerClient.getAiActionProposal;
      expect(selectedEndpoint).toHaveBeenCalledExactlyOnceWith("VeryHard", 0);
      expect(mockWorkerClient.exportState).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiScoredCandidates).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiActionProposalFromScores).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiActionProposalFromScoresWithDiagnostics).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiTacticalActionProposal).not.toHaveBeenCalled();
      expect(mockWorkerClient.getAiTacticalActionProposalWithDiagnostics).not.toHaveBeenCalled();
      expect(warn).not.toHaveBeenCalled();
    } finally {
      warn.mockRestore();
    }
  });

  it("retires a failed VeryHard pool before the next decision", async () => {
    const proposal: AiActionProposal = {
      token: "authoritative-token",
      semanticOwner: 0,
      actor: 0,
      action: { type: "PassPriority" },
    };
    mockWorkerClient.getState.mockResolvedValue({
      state: gameStateFactory.priority().build(),
      derived: {},
    });
    mockWorkerClient.getAiScoredCandidates.mockRejectedValue(new Error("pool worker crashed"));
    mockWorkerClient.getAiActionProposal.mockResolvedValue(proposal);
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await adapter.initialize();
      adapter.cardDbLoaded = true;

      await expect(adapter.getAiActionProposal("VeryHard", 0)).resolves.toEqual(proposal);
      const firstPoolScoreCallCount = mockWorkerClient.getAiScoredCandidates.mock.calls.length;
      await expect(adapter.getAiActionProposal("VeryHard", 0)).resolves.toEqual(proposal);

      expect(firstPoolScoreCallCount).toBeGreaterThan(0);
      expect(mockWorkerClient.getAiScoredCandidates).toHaveBeenCalledTimes(firstPoolScoreCallCount);
      expect(mockWorkerClient.getAiActionProposal).toHaveBeenCalledTimes(2);
      expect(mockWorkerClient.getAiTacticalActionProposal).not.toHaveBeenCalled();
      expect(warn).toHaveBeenCalledOnce();
    } finally {
      warn.mockRestore();
    }
  });

  it("falls back after a stalled VeryHard pool score", async () => {
    vi.useFakeTimers();
    const proposal: AiActionProposal = {
      token: "authoritative-token",
      semanticOwner: 0,
      actor: 0,
      action: { type: "PassPriority" },
    };
    mockWorkerClient.getState.mockResolvedValue({
      state: gameStateFactory.priority().build(),
      derived: {},
    });
    mockWorkerClient.getAiScoredCandidates.mockReturnValue(new Promise(() => {}));
    mockWorkerClient.getAiActionProposal.mockResolvedValue(proposal);
    mockWorkerClient.getAiTacticalActionProposal.mockResolvedValue(proposal);
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await adapter.initialize();
      adapter.cardDbLoaded = true;

      const decision = adapter.getAiActionProposal("VeryHard", 0);
      await vi.advanceTimersByTimeAsync(5_000);

      await expect(decision).resolves.toEqual(proposal);
      const firstPoolScoreCallCount = mockWorkerClient.getAiScoredCandidates.mock.calls.length;
      await expect(adapter.getAiActionProposal("VeryHard", 0)).resolves.toEqual(proposal);

      expect(mockWorkerClient.exportState).toHaveBeenCalledOnce();
      expect(firstPoolScoreCallCount).toBeGreaterThan(0);
      expect(mockWorkerClient.getAiScoredCandidates).toHaveBeenCalledTimes(firstPoolScoreCallCount);
      expect(mockWorkerClient.getAiTacticalActionProposal).toHaveBeenCalledOnce();
      expect(mockWorkerClient.getAiActionProposal).toHaveBeenCalledOnce();
      expect(warn).not.toHaveBeenCalled();
    } finally {
      warn.mockRestore();
    }
  });

  it("uses the tactical engine proposal when a diagnostic pool score times out", async () => {
    vi.useFakeTimers();
    const proposal: AiActionProposal = {
      token: "tactical-token",
      semanticOwner: 0,
      actor: 0,
      action: { type: "PassPriority" },
    };
    const receipt: AiDecisionDiagnosticReceipt = {
      semanticOwner: 0,
      authorizedActor: 0,
      selectedAction: { type: "PassPriority" },
      status: "direct",
      selectionExplanation: "The tactical fallback selected an engine-issued action.",
      samplingTemperature: null,
      candidates: [],
    };
    mockWorkerClient.getState.mockResolvedValue({
      state: gameStateFactory.priority().build(),
      derived: {},
    });
    mockWorkerClient.getAiScoredCandidates.mockReturnValue(new Promise(() => {}));
    mockWorkerClient.getAiTacticalActionProposalWithDiagnostics.mockResolvedValue({ proposal, receipt });
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await adapter.initialize();
      adapter.cardDbLoaded = true;
      adapter.setAiDecisionDiagnosticsEnabled(true);

      const decision = adapter.getAiActionProposal("VeryHard", 0);
      await vi.advanceTimersByTimeAsync(5_000);

      await expect(decision).resolves.toEqual(proposal);
      expect(mockWorkerClient.getAiTacticalActionProposalWithDiagnostics).toHaveBeenCalledOnce();
      expect(mockWorkerClient.getAiActionProposalWithDiagnostics).not.toHaveBeenCalled();
      expect(warn).not.toHaveBeenCalled();
    } finally {
      warn.mockRestore();
    }
  });

  it("implements EngineAdapter interface", () => {
    const _check: EngineAdapter = adapter;
    expect(_check).toBeDefined();
    expect(typeof adapter.initialize).toBe("function");
    expect(typeof adapter.submitAction).toBe("function");
    expect(typeof adapter.getState).toBe("function");
    expect(typeof adapter.dispose).toBe("function");
  });

  describe("initialize", () => {
    it("creates worker client and initializes", async () => {
      await adapter.initialize();
      expect(mockWorkerClient.initialize).toHaveBeenCalledOnce();
    });

    it("is idempotent - second call is a no-op", async () => {
      await adapter.initialize();
      await adapter.initialize();
      expect(mockWorkerClient.initialize).toHaveBeenCalledOnce();
    });

    it("dedupes concurrent calls into one worker (no orphaned instance)", async () => {
      // Two callers race before the first settles (e.g. menu card-DB warm vs an
      // un-gated Resume click). Without the in-flight guard each would spawn a
      // worker, orphaning the first ~90 MB instance.
      await Promise.all([adapter.initialize(), adapter.initialize()]);
      expect(vi.mocked(EngineWorkerClient)).toHaveBeenCalledOnce();
      expect(mockWorkerClient.initialize).toHaveBeenCalledOnce();
    });

    it("disposes a worker that fails initialization and falls back to main-thread WASM", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(
        new Error("WASM initialization failed"),
      );

      await expect(adapter.initialize()).resolves.toBeUndefined();

      expect(mockWorkerClient.dispose).toHaveBeenCalledOnce();
      expect(ensureWasmInit).toHaveBeenCalledOnce();
      expect(adapter.getEngineClient()).toBeNull();
    });

    it("rejects initialization canceled by disposal", async () => {
      let finishInitialization!: () => void;
      mockWorkerClient.initialize.mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            finishInitialization = resolve;
          }),
      );

      const staleInitialization = adapter.initialize();
      adapter.dispose();
      finishInitialization();
      await expect(staleInitialization).rejects.toMatchObject({
        code: AdapterErrorCode.NOT_INITIALIZED,
        message: "Adapter initialization was canceled. Please try again.",
      });

      await expect(adapter.ping()).rejects.toMatchObject({
        code: AdapterErrorCode.NOT_INITIALIZED,
      });

      await adapter.initialize();
      expect(vi.mocked(EngineWorkerClient)).toHaveBeenCalledTimes(2);
      await expect(adapter.ping()).resolves.toBe("phase-rs engine ready");
    });
  });

  describe("warmCardDatabase", () => {
    it("initializes and loads the card database, flipping the latch", async () => {
      await adapter.warmCardDatabase();
      expect(mockWorkerClient.initialize).toHaveBeenCalledOnce();
      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(adapter.cardDbLoaded).toBe(true);
    });

    it("throws when the database fails to load (so the store can show error)", async () => {
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error("boom"));
      await expect(adapter.warmCardDatabase()).rejects.toThrow();
      expect(adapter.cardDbLoaded).toBe(false);
    });
  });

  describe("cardDbReady notifications", () => {
    it("notifies shared listeners once when the shared adapter transitions to loaded, after a failed load too", async () => {
      const ready = vi.fn();
      const unsub = subscribeSharedCardDbReady(ready);
      onTestFinished(() => {
        unsub();
        getSharedAdapter().dispose();
      });

      const shared = getSharedAdapter();
      mockWorkerClient.loadCardDbFromUrl
        .mockRejectedValueOnce(new Error("transient outage"))
        .mockResolvedValueOnce(100);

      await expect(shared.checkDeckCompatibility({ main_deck: ["Shock"] })).rejects.toThrow(
        "transient outage",
      );
      expect(ready).not.toHaveBeenCalled();

      await shared.getCardFaceData("Agent of Acquisitions");
      expect(ready).toHaveBeenCalledTimes(1);

      // Subsequent calls short-circuit on the latch without re-notifying.
      await shared.getCardFaceData("Shock");
      expect(ready).toHaveBeenCalledTimes(1);
    });

    it("does not notify shared listeners if the shared adapter is disposed while the card-DB load is in flight", async () => {
      const ready = vi.fn();
      const unsub = subscribeSharedCardDbReady(ready);
      onTestFinished(() => {
        unsub();
        getSharedAdapter().dispose();
      });

      let resolveLoad!: (count: number) => void;
      let markLoadStarted!: () => void;
      const loadStarted = new Promise<void>((resolve) => { markLoadStarted = resolve; });
      mockWorkerClient.loadCardDbFromUrl.mockImplementationOnce(
        () => new Promise<number>((resolve) => {
          resolveLoad = resolve;
          markLoadStarted();
        }),
      );

      const shared = getSharedAdapter();
      const loading = shared.warmCardDatabase();
      await loadStarted;
      shared.dispose();
      resolveLoad(100);

      await expect(loading).rejects.toThrow("Card database failed to load");
      expect(shared.cardDbLoaded).toBe(false);
      expect(ready).not.toHaveBeenCalled();
    });

    it("notifies shared listeners only for the current shared adapter after disposal and recreation", async () => {
      const sharedReady = vi.fn();
      const unsub = subscribeSharedCardDbReady(sharedReady);
      onTestFinished(() => {
        unsub();
        getSharedAdapter().dispose();
      });

      // A private adapter does not trigger the shared card-DB ready signal.
      await adapter.warmCardDatabase();
      expect(sharedReady).not.toHaveBeenCalled();

      // The shared adapter fails first, then succeeds via getCardFaceData.
      const shared = getSharedAdapter();
      mockWorkerClient.loadCardDbFromUrl
        .mockRejectedValueOnce(new Error("db down"))
        .mockResolvedValueOnce(100);
      await expect(shared.warmCardDatabase()).rejects.toThrow("db down");
      expect(sharedReady).not.toHaveBeenCalled();

      await shared.getCardFaceData("Agent of Acquisitions");
      expect(sharedReady).toHaveBeenCalledTimes(1);

      // After disposing and recreating the shared adapter, loading on the stale prior
      // instance does not notify; only the current shared adapter reports ready.
      shared.dispose();
      const recreated = getSharedAdapter();
      expect(recreated).not.toBe(shared);

      await shared.warmCardDatabase();
      expect(shared.cardDbLoaded).toBe(true);
      expect(sharedReady).toHaveBeenCalledTimes(1);
      shared.dispose();

      await recreated.getCardFaceData("Agent of Acquisitions");
      expect(sharedReady).toHaveBeenCalledTimes(2);

      unsub();
      recreated.dispose();
      await getSharedAdapter().warmCardDatabase();
      expect(sharedReady).toHaveBeenCalledTimes(2);
    });
  });

  describe("checkDeckCompatibility", () => {
    it("ensures the DB is loaded then delegates to the worker", async () => {
      const request = { main_deck: ["Forest"], sideboard: [], commander: [] };
      const result = await adapter.checkDeckCompatibility(request);
      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(mockWorkerClient.evaluateDeckCompatibility).toHaveBeenCalledWith(request);
      expect(result).toEqual({
        standard: { compatible: true, reasons: [] },
        color_distribution: [],
      });
    });
  });

  describe("estimateBracket", () => {
    it("rejects before delegating when the card database fails to load", async () => {
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error("card DB error"));
      const request = {
        deck: {
          commander: ["Atraxa, Praetors' Voice"],
          main_deck: ["Forest"],
          sideboard: [],
          companion: [],
          signature_spell: [],
          combo_declaration: { kind: "undeclared" as const },
        },
        declared_tier: null,
      };

      await expect(adapter.estimateBracket(request)).rejects.toThrow("card DB error");
      expect(mockWorkerClient.estimateBracketForDeck).not.toHaveBeenCalled();
    });

    it("rejects an invalid worker payload at the shared adapter boundary", async () => {
      mockWorkerClient.estimateBracketForDeck.mockResolvedValueOnce({ tier: "upgraded" });
      const request = {
        deck: {
          commander: ["Atraxa, Praetors' Voice"],
          main_deck: ["Forest"],
          sideboard: [],
          companion: [],
          signature_spell: [],
          combo_declaration: { kind: "undeclared" as const },
        },
        declared_tier: null,
      };

      await expect(adapter.estimateBracket(request)).rejects.toThrow(
        "estimate_bracket_for_deck returned an invalid bracket estimate",
      );
    });
  });

  describe("deckSignals", () => {
    it("deckSignals rejects and never calls the worker when the card DB is not loaded", async () => {
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error("card DB error"));
      const deck = {
        commander: ["Atraxa, Praetors' Voice"],
        main_deck: ["Forest"],
        sideboard: [],
        companion: [],
        signature_spell: [],
        combo_declaration: { kind: "undeclared" as const },
      };

      await expect(adapter.deckSignals(deck)).rejects.toThrow("card DB error");
      expect(mockWorkerClient.deckSignalsForDeck).not.toHaveBeenCalled();
    });
  });

  // The pool that actually broke the live site was fetched fine and then
  // rejected by serde, so these pin the distinction the old code lost: a
  // schema-rejected database must not be reported as an uncalled loader.
  describe("card database load failure reaches the caller", () => {
    const SCHEMA_ERROR =
      "Failed to parse card database: unknown variant `Tap`, expected one of `DealDamage`, `SetTapState`";

    it("reports the underlying cause, not a missing-loader message", async () => {
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error(SCHEMA_ERROR));
      const err = await adapter
        .checkDeckCompatibility({ main_deck: ["Forest"] })
        .then(() => null, (e: Error) => e);
      expect(err).toBeInstanceOf(Error);
      expect(err!.message).toContain("unknown variant `Tap`");
      expect(err!.message).not.toContain("Call loadCardDb");
    });

    it("does not consult the worker once the database is known to be absent", async () => {
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error(SCHEMA_ERROR));
      await expect(
        adapter.checkDeckCompatibility({ main_deck: ["Forest"] }),
      ).rejects.toThrow();
      expect(mockWorkerClient.evaluateDeckCompatibility).not.toHaveBeenCalled();
    });

    // The discriminator: without this, every assertion above would still pass
    // if the strict gate simply rejected unconditionally.
    it("still delegates normally when the database loads", async () => {
      const request = { main_deck: ["Forest"] };
      await expect(adapter.checkDeckCompatibility(request)).resolves.toEqual({
        standard: { compatible: true, reasons: [] },
        color_distribution: [],
      });
      expect(mockWorkerClient.evaluateDeckCompatibility).toHaveBeenCalledWith(request);
    });

    // serde names every variant it rejected, which is thousands of characters.
    it("trims a very long cause but keeps the diagnostic head", async () => {
      const longCause = `${SCHEMA_ERROR}${", `Filler`".repeat(400)}`;
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error(longCause));
      const err = await adapter
        .checkDeckCompatibility({ main_deck: ["Forest"] })
        .then(() => null, (e: Error) => e);
      expect(err).toBeInstanceOf(Error);
      expect(err!.message).toContain("unknown variant `Tap`");
      expect(err!.message).toMatch(/…$/);
      expect(err!.message.length).toBeLessThan(longCause.length);
      // The full text stays reachable for diagnosis even though the message is trimmed.
      expect((err as Error & { cause?: Error }).cause?.message).toBe(longCause);
    });

    it("applies to game creation too, not only the compatibility chip", async () => {
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error(SCHEMA_ERROR));
      await adapter.initialize();
      await expect(
        adapter.initializeGame({ main_deck: ["Forest"] }),
      ).rejects.toThrow("unknown variant `Tap`");
      expect(mockWorkerClient.initializeGame).not.toHaveBeenCalled();
    });
  });

  // Symmetric with the block above, and load-bearing for exactly one reason: a
  // copy-paste slip inside `evaluateDeckFormatGate`'s real implementation —
  // calling `evaluateDeckCompatibility` instead of `evaluateDeckFormatGate` —
  // would silently restore the UI-hint path's "no opinion" answer on the
  // security gate, and every fully-mocked `p2p-adapter` test would still pass.
  // This is the only layer that can catch it.
  describe("evaluateDeckFormatGate", () => {
    it("ensures the DB is loaded then delegates to the gate worker method", async () => {
      const request = { main_deck: ["Forest"], sideboard: [], selected_format: "Custom:0" };
      const result = await adapter.evaluateDeckFormatGate(request);
      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(mockWorkerClient.evaluateDeckFormatGate).toHaveBeenCalledWith(request);
      // The UI-hint method must NOT be what a gate call reaches.
      expect(mockWorkerClient.evaluateDeckCompatibility).not.toHaveBeenCalled();
      expect(result).toEqual({ compatible: true, reasons: [] });
    });
  });

  // Every p2p-adapter suite mocks `WasmAdapter` out, so this is the only layer
  // that sees a forwarding slip in `checkDeckPrintingsBounds`, and on a
  // fail-closed admission a slip kicks every P2P guest. The check reads no card
  // database, so a stray `requireCardDb` (or a copy of the format-gate body)
  // must fail here.
  describe("checkDeckPrintingsBounds", () => {
    const printings = [
      { section: "main_deck", name: "Plains", count: 1, printing: { set_code: "M21", collector_number: "1" } },
      { section: "main_deck", name: "Island", count: 1, printing: { set_code: "M21", collector_number: "2" } },
    ];

    it("forwards to the sidecar worker method without a card-database gate", async () => {
      await expect(adapter.checkDeckPrintingsBounds(printings)).resolves.toBeUndefined();
      // Reach guard: the adapter initialized and reached the worker.
      expect(mockWorkerClient.initialize).toHaveBeenCalledOnce();
      expect(mockWorkerClient.checkDeckPrintingsBounds).toHaveBeenCalledWith(printings);
      expect(mockWorkerClient.loadCardDbFromUrl).not.toHaveBeenCalled();
      expect(mockWorkerClient.evaluateDeckFormatGate).not.toHaveBeenCalled();
    });

    it("rejects with the engine's reason", async () => {
      mockWorkerClient.checkDeckPrintingsBounds.mockRejectedValueOnce(
        new Error("printings must contain at most 2048 entries"),
      );
      await expect(adapter.checkDeckPrintingsBounds(printings)).rejects.toThrow(
        "printings must contain at most 2048 entries",
      );
    });
  });

  describe("custom format save/select", () => {
    it("delegates a lobby-config save to the engine", async () => {
      const config = { format: "Commander" };
      const result = await adapter.customFormatFromLobbyConfig("My Format", config);
      expect(mockWorkerClient.customFormatFromLobbyConfig).toHaveBeenCalledWith(
        "My Format",
        config,
      );
      expect(result).toEqual({ label: "My Format" });
    });

    it("delegates custom-rule resolution to the engine's own resolver", async () => {
      const rules = { id: 0 };
      const result = await adapter.formatConfigForCustomRules(rules);
      expect(mockWorkerClient.formatConfigForCustomRules).toHaveBeenCalledWith(rules);
      expect(result).toEqual({ format: "Custom:0" });
    });
  });

  describe("card display queries", () => {
    it("loads the DB once and routes every query through the shared worker", async () => {
      await expect(adapter.getCardFaceData("Lightning Bolt")).resolves.toEqual({
        name: "Lightning Bolt",
      });
      await expect(adapter.getCardParseDetails("Lightning Bolt")).resolves.toEqual([
        { category: "ability" },
      ]);
      await expect(adapter.getCardRulings("Lightning Bolt")).resolves.toEqual([
        { date: "2020-01-01", text: "Test" },
      ]);

      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(mockWorkerClient.getCardFaceData).toHaveBeenCalledWith("Lightning Bolt");
      expect(mockWorkerClient.getCardParseDetails).toHaveBeenCalledWith("Lightning Bolt");
      expect(mockWorkerClient.getCardRulings).toHaveBeenCalledWith("Lightning Bolt");
    });

    it("canonicalCardNames ensures the DB is loaded then delegates to the worker", async () => {
      mockWorkerClient.canonicalCardNames.mockResolvedValueOnce(["Revival // Revenge", null]);

      await expect(
        adapter.canonicalCardNames(["Revival/Revenge", "Not A Card"]),
      ).resolves.toEqual(["Revival // Revenge", null]);

      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(mockWorkerClient.canonicalCardNames).toHaveBeenCalledWith([
        "Revival/Revenge",
        "Not A Card",
      ]);
    });
  });

  describe("query", () => {
    it("loads the card database before a query that reads it", async () => {
      await expect(adapter.query("classifyDeck", ["Forest"])).resolves.toBe("answer");

      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(mockWorkerClient.query).toHaveBeenCalledWith("classifyDeck", [["Forest"]]);
    });

    // The Play setup screen asks for the format's deck supply before any game
    // starts; it must not pull the ~90 MB database in to answer.
    it("answers a format query without loading the card database", async () => {
      await expect(adapter.query("deckSupplyForFormat", "Standard")).resolves.toBe("answer");

      expect(mockWorkerClient.loadCardDbFromUrl).not.toHaveBeenCalled();
      expect(mockWorkerClient.query).toHaveBeenCalledWith("deckSupplyForFormat", ["Standard"]);
    });
  });

  describe("submitAction", () => {
    const createCard = (count: number) => ({
      type: "Debug" as const,
      data: {
        type: "CreateCard" as const,
        data: {
          card_name: "Lightning Bolt",
          owner: 0,
          zone: "Hand" as const,
          run_etb: false,
          nonlegendary: false,
          creation_kind: "Card" as const,
          count,
        },
      },
    });

    it("throws AdapterError with NOT_INITIALIZED if not initialized", async () => {
      await expect(
        adapter.submitAction({ type: "PassPriority" }, 0),
      ).rejects.toThrow(AdapterError);

      try {
        await adapter.submitAction({ type: "PassPriority" }, 0);
      } catch (error) {
        expect(error).toBeInstanceOf(AdapterError);
        const adapterError = error as AdapterError;
        expect(adapterError.code).toBe(AdapterErrorCode.NOT_INITIALIZED);
        expect(adapterError.recoverable).toBe(true);
      }
    });

    it("delegates to worker client", async () => {
      await adapter.initialize();
      await adapter.submitAction({ type: "PassPriority" }, 0);
      expect(mockWorkerClient.submitAction).toHaveBeenCalledWith(
        0,
        { type: "PassPriority" },
      );
    });

    it.each(["Resolved", "AllTargetsIllegal", "InterveningIfFalse", "NoLegalTarget", "Countered", undefined] as const)(
      "preserves StackResolved outcome %s without inferring legacy success", async (outcome) => {
        await adapter.initialize();
        const events: GameEvent[] = [{
          type: "StackResolved",
          data: { object_id: 17, ...(outcome === undefined ? {} : { outcome }) },
        }];
        mockWorkerClient.submitAction.mockResolvedValueOnce({ events, log_entries: [] });
        const result = await adapter.submitAction({ type: "PassPriority" }, 0);
        expect(result.events).toEqual(events);
      },
    );

    it("submits a zero-count debug create without loading the card database", async () => {
      await adapter.initialize();

      await expect(adapter.submitAction(createCard(0), 0)).resolves.toEqual({
        events: [],
        log_entries: [],
      });

      expect(mockWorkerClient.submitAction).toHaveBeenCalledOnce();
      expect(mockWorkerClient.loadCardDbFromUrl).not.toHaveBeenCalled();
    });

    it("does not load the card database when Rust rejects debug-create preflight", async () => {
      mockWorkerClient.submitAction.mockRejectedValueOnce(
        new Error("Engine error: DebugAction is only allowed in Sandbox mode"),
      );
      await adapter.initialize();

      await expect(adapter.submitAction(createCard(1), 0)).rejects.toThrow(
        "DebugAction is only allowed in Sandbox mode",
      );

      expect(mockWorkerClient.submitAction).toHaveBeenCalledOnce();
      expect(mockWorkerClient.loadCardDbFromUrl).not.toHaveBeenCalled();
    });

    it("preserves a structured rejection without parsing its message", async () => {
      const rejection = {
        code: "wrong_player" as const,
        disposition: "unauthorized" as const,
        message: "That action belongs to a different player.",
        related_object_ids: [42],
      };
      mockWorkerClient.submitAction.mockRejectedValueOnce(
        new AdapterError(AdapterErrorCode.ACTION_REJECTED, rejection.message, true, undefined, rejection),
      );
      await adapter.initialize();

      await expect(adapter.submitAction({ type: "PassPriority" }, 0)).rejects.toMatchObject({
        code: AdapterErrorCode.ACTION_REJECTED,
        rejection,
      });
    });

    it("loads the card database and retries only after Rust admits a nonzero create", async () => {
      mockWorkerClient.submitAction
        .mockRejectedValueOnce(new Error("Engine error: card database not loaded"))
        .mockResolvedValueOnce({ events: [], log_entries: [] });
      await adapter.initialize();

      await expect(adapter.submitAction(createCard(1), 0)).resolves.toEqual({
        events: [],
        log_entries: [],
      });

      expect(mockWorkerClient.submitAction).toHaveBeenCalledTimes(2);
      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(mockWorkerClient.submitAction.mock.invocationCallOrder[0])
        .toBeLessThan(mockWorkerClient.loadCardDbFromUrl.mock.invocationCallOrder[0]);
      expect(mockWorkerClient.loadCardDbFromUrl.mock.invocationCallOrder[0])
        .toBeLessThan(mockWorkerClient.submitAction.mock.invocationCallOrder[1]);
    });

    // Regression: state-loss classification splits on whether the panic
    // hook captured a message. ENGINE_PANIC must NOT be retried (re-running
    // the same input re-panics — the user-reported "ai-getAction-retry"
    // failure mode); STATE_LOST stays recoverable. Both pivots happen
    // inside `classifyEngineErrorAsync` and depend on `takeLastPanic`.
    describe("state-loss classification", () => {
      const stateLostError = new Error(
        "NOT_INITIALIZED: get_game_state returned null",
      );

      it("classifies as ENGINE_PANIC when panic was captured", async () => {
        await adapter.initialize();
        mockWorkerClient.submitAction.mockRejectedValueOnce(stateLostError);
        mockWorkerClient.takeLastPanic.mockResolvedValueOnce(
          "panicked at engine/src/foo.rs:42:1: assertion failed",
        );

        try {
          await adapter.submitAction({ type: "PassPriority" }, 0);
          expect.fail("expected ENGINE_PANIC");
        } catch (err) {
          expect(err).toBeInstanceOf(AdapterError);
          const adapterError = err as AdapterError;
          expect(adapterError.code).toBe(AdapterErrorCode.ENGINE_PANIC);
          expect(adapterError.recoverable).toBe(false);
          expect(adapterError.panic).toContain("assertion failed");
        }
      });

      it("classifies as STATE_LOST when no panic captured", async () => {
        await adapter.initialize();
        mockWorkerClient.submitAction.mockRejectedValueOnce(stateLostError);
        mockWorkerClient.takeLastPanic.mockResolvedValueOnce(null);

        try {
          await adapter.submitAction({ type: "PassPriority" }, 0);
          expect.fail("expected STATE_LOST");
        } catch (err) {
          expect(err).toBeInstanceOf(AdapterError);
          const adapterError = err as AdapterError;
          expect(adapterError.code).toBe(AdapterErrorCode.STATE_LOST);
          expect(adapterError.recoverable).toBe(true);
          expect(adapterError.panic).toBeUndefined();
        }
      });

      it("falls back to STATE_LOST when takeLastPanic itself rejects", async () => {
        // Defensive path — if the worker has truly died, the takePanic
        // request rejects (via onerror) and we must not propagate that
        // rejection. The user gets the legacy STATE_LOST flow rather than
        // a confusing secondary error.
        await adapter.initialize();
        mockWorkerClient.submitAction.mockRejectedValueOnce(stateLostError);
        mockWorkerClient.takeLastPanic.mockRejectedValueOnce(
          new Error("worker disposed"),
        );

        try {
          await adapter.submitAction({ type: "PassPriority" }, 0);
          expect.fail("expected STATE_LOST fallback");
        } catch (err) {
          expect(err).toBeInstanceOf(AdapterError);
          expect((err as AdapterError).code).toBe(AdapterErrorCode.STATE_LOST);
        }
      });
    });
  });

  it.each(["worker", "main thread"])("forwards viewer payment projections and submits the chooser’s action on %s", async path => {
    const { paymentFrame, resolutionCases } = await import("./resolutionPaymentFixture");
    if (path !== "worker") mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await adapter.initialize();
    const submit = path === "worker" ? mockWorkerClient.submitAction : submitActionJs;
    if (path !== "worker") {
      submitActionJs.mockReturnValue({ status: "applied", result: { events: [], log_entries: [] } });
      onTestFinished(() => { submitActionJs.mockReset(); });
    }
    for (const [name, action] of resolutionCases) {
      const { wait, chooser, viewers } = paymentFrame(name);
      const envelope = (seat: number) => ({ state: { ...buildGameState(), waiting_for: wait }, derived: viewers[seat] });
      const transition = { state: envelope(1), events: [], actions: [], autoPassRecommended: false };
      if (path === "worker") {
        mockWorkerClient.getState.mockResolvedValueOnce(envelope(0));
        mockWorkerClient.getViewerTransitionSnapshot.mockResolvedValueOnce(transition);
      } else {
        getGameStateJs.mockReturnValueOnce(envelope(0));
        getViewerTransitionSnapshotJs.mockReturnValueOnce(transition);
      }
      const seats = [await adapter.getState(), (await adapter.getViewerTransitionSnapshot(1, [])).state];
      for (const [id, state] of seats.entries()) {
        expect(state.derived?.choice_presentation).toEqual(viewers[id].choice_presentation);
      }
      expect(seats[chooser].waiting_for).toEqual(wait);
      const count = submit.mock.calls.length;
      await adapter.submitAction(action, chooser);
      expect(submit.mock.calls.slice(count)).toEqual([[chooser, action]]);
    }
  });

  it.each(["worker", "main thread"].flatMap(path => [0, 1, 2].map(index => [path, index] as const)))(
    "retains optional cost answers and viewer filtering on %s %i", async (path, index) => {
    const { kickerActions } = await import("./kickerFixture");
    const { declarationCases, declarationProjection, capturedDeclaration, actionFrames } = await import("./buybackFixture");
    if (path !== "worker") mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await adapter.initialize();
    const submit = path === "worker" ? mockWorkerClient.submitAction : submitActionJs;
    if (path !== "worker") {
      submitActionJs.mockReturnValue({ status: "applied", result: { events: [], log_entries: [] } });
      onTestFinished(() => { submitActionJs.mockReset(); });
    }
    for (const name of declarationCases) {
      const { deriveChoice, expectChoice, chooser } = declarationProjection(name);
      const key = actionFrames.find(frame => frame === name);
      const capture = key && capturedDeclaration(key);
      const game = () => capture ? { ...buildGameState(), waiting_for: capture.wait } : buildGameState();
      {
        const action = kickerActions[index];
        const envelope = { state: game(), derived: deriveChoice(0) };
        const transition = { state: { state: game(), derived: deriveChoice(1) },
          actions: [], autoPassRecommended: false, events: [], viewerInteraction: chooser === 1 ? capture?.interaction : undefined };
        if (path === "worker") {
          mockWorkerClient.getState.mockResolvedValueOnce(envelope);
          mockWorkerClient.getViewerTransitionSnapshot.mockResolvedValueOnce(transition);
        } else {
          getGameStateJs.mockReturnValueOnce(envelope);
          getViewerTransitionSnapshotJs.mockReturnValueOnce(transition);
        }
        const current = await adapter.getState();
        const snapshot = await adapter.getViewerTransitionSnapshot(1, []);
        const next = snapshot.state;
        if (capture?.interaction) {
          if (chooser === 0) {
            const legal = { actions: [], autoPassRecommended: false, viewerInteraction: capture.interaction };
            if (path === "worker") mockWorkerClient.getLegalActions.mockResolvedValueOnce(legal);
            else getLegalActionsForViewerJs.mockReturnValueOnce(legal);
            expect((await adapter.getLegalActions()).viewerInteraction).toEqual(capture.interaction);
          } else expect(snapshot.viewerInteraction).toEqual(capture.interaction);
        }
        expectChoice(current, chooser === 0);
        expectChoice(next, chooser === 1);
        if (capture) {
          expect(current.waiting_for).toEqual(capture.wait);
          expect(next.waiting_for).toEqual(capture.wait);
          expect((chooser === 0 ? current : next).derived?.choice_presentation).toEqual(capture.view);
        }
        const parallel = path === "worker" ? mockWorkerClient.submitInteraction : fallbackSubmitInteraction;
        const interactions = parallel.mock.calls.length;
        const before = submit.mock.calls.length;
        await adapter.submitAction(action, chooser);
        expect(parallel.mock.calls).toHaveLength(interactions);
        expect(submit.mock.calls.slice(before), name).toEqual([[chooser, action]]);
      }
    }
  });

  describe("getState", () => {
    it.each(["worker", "main thread"])("retains activation preview text through %s envelopes", async (path) => {
      const text = {
        42: { 1: "Equip {2}: Attach ~ to target creature you control. Activate only as a sorcery." },
        73: { 0: "{T}, Sacrifice ~: Add one mana of any color" },
      };
      const envelope = { state: buildGameState(), derived: { activation_preview_text: structuredClone(text) } };
      const transition = { state: envelope, actions: [], autoPassRecommended: false, events: [] };
      if (path === "worker") {
        mockWorkerClient.getState.mockResolvedValueOnce(envelope);
        mockWorkerClient.getViewerTransitionSnapshot.mockResolvedValueOnce(transition);
      } else {
        mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
        getGameStateJs.mockReturnValueOnce(envelope);
        getViewerTransitionSnapshotJs.mockReturnValueOnce(transition);
      }
      await adapter.initialize();
      expect((await adapter.getState()).derived?.activation_preview_text).toEqual(text);
      const snapshot = await adapter.getViewerTransitionSnapshot(1, []);
      expect(snapshot.state.derived?.activation_preview_text).toEqual(text);
    });

    // Tauri desktop uses this adapter too (see the `EngineAdapter` doc).
    const resultReads: {
      name: string;
      worker: (envelope: unknown) => void;
      mainThread: (envelope: unknown) => void;
      read: () => Promise<GameState>;
    }[] = [
      {
        name: "getState",
        worker: (envelope) => mockWorkerClient.getState.mockResolvedValueOnce(envelope),
        mainThread: (envelope) => getGameStateJs.mockReturnValueOnce(envelope),
        read: () => adapter.getState(),
      },
      {
        name: "getSnapshot",
        worker: (envelope) => mockWorkerClient.getSnapshot.mockResolvedValueOnce({
          state: envelope,
          legalResult: { actions: [], autoPassRecommended: false },
        }),
        mainThread: (envelope) => getGameStateJs.mockReturnValueOnce(envelope),
        read: async () => (await adapter.getSnapshot()).state,
      },
      {
        name: "getFilteredState",
        worker: (envelope) => mockWorkerClient.getFilteredState.mockResolvedValueOnce(envelope),
        mainThread: (envelope) => getFilteredGameStateJs.mockReturnValueOnce(envelope),
        read: () => adapter.getFilteredState(1),
      },
      {
        name: "getViewerSnapshot",
        worker: (envelope) => mockWorkerClient.getViewerSnapshot.mockResolvedValueOnce({ state: envelope }),
        mainThread: (envelope) => getViewerSnapshotJs.mockReturnValueOnce({ state: envelope }),
        read: async () => (await adapter.getViewerSnapshot(1)).state,
      },
      {
        name: "getViewerTransitionSnapshot",
        worker: (envelope) =>
          mockWorkerClient.getViewerTransitionSnapshot.mockResolvedValueOnce({ state: envelope }),
        mainThread: (envelope) => getViewerTransitionSnapshotJs.mockReturnValueOnce({ state: envelope }),
        read: async () => (await adapter.getViewerTransitionSnapshot(1, [])).state,
      },
    ];
    it.each(resultDerivedSequences().flatMap(({ label, frames }) =>
      resultReads.flatMap(({ name, worker, mainThread, read }) => [
        { name, label, frames, read, path: "worker", arrange: worker },
        { name, label, frames, read, path: "main thread", arrange: mainThread },
      ])))(
      "$name returns each result in turn from the $path, $label",
      async ({ frames, read, path, arrange }) => {
        if (path !== "worker") mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
        await adapter.initialize();
        for (const [index, frame] of frames.entries()) {
          arrange({ state: buildGameState(), derived: structuredClone(frame) });
          expectDerivedResult(await read(), frame, `frame ${index}`);
        }
      },
    );

    it("throws if not initialized", async () => {
      await expect(adapter.getState()).rejects.toThrow(AdapterError);
    });

    it("returns game state from worker", async () => {
      await adapter.initialize();
      const state = await adapter.getState();
      expect(state.turn_number).toBe(1);
      expect(state.active_player).toBe(0);
      expect(state.phase).toBe("Untap");
      expect(state.players).toHaveLength(2);
    });
  });

  describe("dispose", () => {
    it("cleans up state and prevents further operations", async () => {
      await adapter.initialize();
      adapter.dispose();
      expect(mockWorkerClient.dispose).toHaveBeenCalledOnce();
      await expect(adapter.getState()).rejects.toThrow(AdapterError);
    });
  });

  describe("restoreState", () => {
    it("serializes a DigChoice mode to JSON and posts it to the worker", async () => {
      await adapter.initialize();

      const mockState = buildGameState({
        turn_number: 3,
        phase: "PreCombatMain",
        players: [],
        waiting_for: digChoiceFixture as WaitingFor,
      });

      await adapter.restoreState(mockState);
      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(mockWorkerClient.restoreState).toHaveBeenCalledWith(
        JSON.stringify(mockState),
      );
      expect(mockWorkerClient.loadCardDbFromUrl.mock.invocationCallOrder[0])
        .toBeLessThan(mockWorkerClient.restoreState.mock.invocationCallOrder[0]);
    });

    it("throws if not initialized", async () => {
      const mockState = buildGameState();
      await expect(adapter.restoreState(mockState)).rejects.toThrow(AdapterError);
    });

    it("throws when the card database fails to load and does not restore", async () => {
      await adapter.initialize();
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error("boom"));
      const mockState = buildGameState({
        turn_number: 3,
        phase: "PreCombatMain",
        players: [],
      });

      await expect(adapter.restoreState(mockState)).rejects.toThrow(
        "Card database failed to load",
      );
      expect(adapter.cardDbLoaded).toBe(false);
      expect(mockWorkerClient.restoreState).not.toHaveBeenCalled();
    });
  });

  describe("local installation and capture", () => {
    const state = buildGameState({ turn_number: 5 });
    const localPosition = mockLocalPosition(state);
    const presentation = { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] };

    it("decodes a worker capture only once on first state access", async () => {
      await adapter.initialize();
      const envelope = { state, precast_shortcut_runtime: { private: true } };
      const json = JSON.stringify(envelope);
      mockWorkerClient.captureLocalCheckpoint.mockResolvedValueOnce({ kind: "captured", context: localPosition, json });
      const parse = vi.spyOn(JSON, "parse");
      try {
        const capture = await adapter.captureLocalCheckpoint(localPosition.position);
        if (capture.kind !== "captured") throw new Error("Missing trusted capture");
        expect(parse).not.toHaveBeenCalledWith(json);
        const first = capture.state;
        expect(first).toEqual(envelope);
        expect(capture.state).toBe(first);
        expect(parse.mock.calls.filter(([input]) => input === json)).toHaveLength(1);
      } finally {
        parse.mockRestore();
      }
    });

    it("checks ownership after the card DB wait before the actual worker post", async () => {
      await adapter.initialize();
      let releaseCardDb!: (count: number) => void;
      mockWorkerClient.loadCardDbFromUrl.mockReturnValueOnce(new Promise((resolve) => { releaseCardDb = resolve; }));
      mockWorkerClient.resumeLocalGame.mockResolvedValueOnce({
        snapshot: { state, legalResult: buildLegalActionsResult(), localPosition },
        presentation, eligible: [], persistence: { kind: "skipped" },
      });
      let firstOwns = true;
      const first = adapter.resumeLocalGame(buildGameState({ turn_number: 4 }), [], () => firstOwns);
      await vi.waitFor(() => expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce());
      firstOwns = false;
      const second = adapter.resumeLocalGame(state, [], () => true);
      releaseCardDb(100);

      await expect(first).resolves.toEqual({ kind: "superseded" });
      await expect(second).resolves.toMatchObject({ kind: "installed", result: { snapshot: { localPosition } } });
      expect(mockWorkerClient.resumeLocalGame).toHaveBeenCalledExactlyOnceWith(JSON.stringify(state), [], PLAYER_ID);
    });

    it.each([false, true])("reads preferences only after fallback admission (superseded: %s)", async (superseded) => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      let current: LocalResumePreferences = { priorityPassingMode: "Standard", phaseStops: [] };
      const latest: LocalResumePreferences = {
        priorityPassingMode: "FullControl", phaseStops: [{ phase: "Upkeep", scope: "AllTurns" }],
      };
      let ownsInstallation = true;
      const admit = vi.fn(() => ownsInstallation).mockImplementationOnce(() => {
        queueMicrotask(() => {
          current = latest;
          ownsInstallation = !superseded;
        });
        return true;
      });
      const trace: string[] = [];
      const readPreferences = vi.fn(() => { trace.push("preferences"); return current; });
      const after = { ...localPosition, position: "after-settings" };
      const finalState = { ...state, priority_passing_modes: { [PLAYER_ID]: latest.priorityPassingMode },
        phase_stops: { [PLAYER_ID]: [...latest.phaseStops] } };
      const saved = { state: finalState, precast_shortcut_runtime: null };
      if (!superseded) {
        restoreGameStateJs.mockImplementationOnce(() => { trace.push("restore"); });
        getGameStateJs.mockImplementationOnce(() => { trace.push("read"); return { state, derived: {} }; })
          .mockImplementationOnce(() => { trace.push("pair"); return { state: finalState, derived: {} }; });
        localGamePositionJs.mockReturnValueOnce(localPosition).mockReturnValueOnce(after);
        const apply = { status: "applied", result: { events: [], log_entries: [] } };
        submitActionJs.mockImplementationOnce(() => { trace.push("mode"); return apply; })
          .mockImplementationOnce(() => { trace.push("stops"); return apply; });
        resumeRestoredGameState.mockImplementationOnce(() => { trace.push("resume"); return presentation; });
        eligibleLocalCheckpointsJs.mockImplementationOnce(() => { trace.push("scope"); return [0]; });
        captureLocalCheckpointJs.mockImplementationOnce(() => {
          trace.push("capture");
          return { kind: "captured", context: after, json: JSON.stringify(saved) };
        });
      }

      const installed = await adapter.resumeLocalGame(state, [state], admit, undefined, readPreferences);

      if (superseded) {
        expect(admit).toHaveBeenCalledTimes(3);
        expect(installed).toEqual({ kind: "superseded" });
        expect(readPreferences).not.toHaveBeenCalled();
        expect(restoreGameStateJs).not.toHaveBeenCalled();
        expect(submitActionJs).not.toHaveBeenCalled();
        expect(resumeRestoredGameState).not.toHaveBeenCalled();
        expect(captureLocalCheckpointJs).not.toHaveBeenCalled();
      } else {
        expect(trace).toEqual(["preferences", "restore", "read", "mode", "stops", "resume", "pair", "scope", "capture"]);
        expect(readPreferences).toHaveReturnedWith(latest);
        expect(submitActionJs.mock.calls).toEqual([
          [PLAYER_ID, { type: "SetPriorityPassingMode", data: { mode: "FullControl" } }],
          [PLAYER_ID, { type: "SetPhaseStops", data: { stops: latest.phaseStops } }],
        ]);
        expect(captureLocalCheckpointJs).toHaveBeenCalledExactlyOnceWith(after.position);
        expect(installed).toMatchObject({ kind: "installed", result: {
          snapshot: { state: finalState, localPosition: after },
          eligible: [0], persistence: { kind: "captured", captured: saved },
        } });
      }
    });

    it("witnesses admission only when the queued fallback restore runs", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      let owns = true;
      const admit = vi.fn(() => owns).mockImplementationOnce(() => {
        queueMicrotask(() => { owns = false; });
        return true;
      });
      const readPreferences = vi.fn((): LocalResumePreferences => ({ priorityPassingMode: "Standard", phaseStops: [] }));
      const observer = { admitted: vi.fn(), settled: vi.fn() };

      await expect(adapter.resumeLocalGame(state, [], admit, undefined, readPreferences, observer))
        .resolves.toEqual({ kind: "superseded" });
      expect(admit).toHaveBeenCalledTimes(3);
      expect(readPreferences).not.toHaveBeenCalled();
      expect(observer.admitted).not.toHaveBeenCalled();
      expect(observer.settled).toHaveBeenCalledExactlyOnceWith({ kind: "unposted" });
      expect(restoreGameStateJs).not.toHaveBeenCalled();
    });

    it.each([false, true])("witnesses a fallback busy restore even if publication closed: %s", async (cancelled) => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      let owns = true;
      const trace: string[] = [];
      const refusal = "restore_game_state refused: undo is disabled in multiplayer sessions";
      const observer = { admitted: vi.fn(() => { trace.push("admitted"); }), settled: vi.fn() };
      // The engine refuses this way only while it hosts, and a hosted game is never cleared.
      isMultiplayerModeJs.mockReturnValue(true);
      // Reset even if nothing read it, or the answer reaches the next test.
      onTestFinished(() => { isMultiplayerModeJs.mockReset(); });
      restoreGameStateJs.mockImplementationOnce(() => {
        trace.push("restore");
        owns = !cancelled;
        throw refusal;
      });

      const result = adapter.resumeLocalGame(state, [], () => owns, undefined, () => {
        trace.push("preferences");
        return { priorityPassingMode: "Standard", phaseStops: [] };
      }, observer);
      if (cancelled) await expect(result).resolves.toEqual({ kind: "superseded" });
      else {
        const failure: unknown = await result.catch((error: unknown) => error);
        expect(failure).toMatchObject({ code: AdapterErrorCode.ENGINE_OCCUPIED, message: refusal });
      }
      expect(trace).toEqual(["preferences", "admitted", "restore"]);
      expect(observer.settled).toHaveBeenCalledExactlyOnceWith({ kind: "occupied" });
      expect(clearGameStateJs).not.toHaveBeenCalled();
    });

    it("types a fallback refusal of an incompatible save by the engine's code", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      const message = "Failed to restore GameState: RESTORE_INCOMPATIBLE_TAP_HISTORY: made by an earlier version";
      const coded = () => { throw Object.assign(new Error(message), { code: "RESTORE_INCOMPATIBLE" }); };
      const refusal = { name: "AdapterError", code: AdapterErrorCode.RESTORE_INCOMPATIBLE, message };

      restoreGameStateJs.mockImplementationOnce(coded);
      await expect(adapter.resumeLocalGame(state, [], () => true)).rejects.toMatchObject(refusal);
      restoreGameStateJs.mockImplementationOnce(coded);
      await expect(adapter.restoreState(state)).rejects.toMatchObject(refusal);

      restoreGameStateJs.mockImplementationOnce(() => { throw message; });
      const failure: unknown = await adapter.resumeLocalGame(state, [], () => true).catch((error: unknown) => error);
      expect(failure).toBeInstanceOf(EngineRestoreRefusal);
    });

    it("tags a fallback continuation refusal after restore as a restore refusal", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      const message = "Player-resource change is not representable for player PlayerId(0)";
      const observer = { admitted: vi.fn(), settled: vi.fn() };
      restoreGameStateJs.mockImplementationOnce(() => undefined);
      resumeRestoredGameState.mockImplementationOnce(() => { throw message; });

      const failure: unknown = await adapter
        .resumeLocalGame(state, [], () => true, undefined, undefined, observer)
        .catch((error: unknown) => error);
      expect(failure).toBeInstanceOf(EngineRestoreRefusal);
      expect(failure).toMatchObject({ message });
      expect(restoreGameStateJs).toHaveBeenCalledExactlyOnceWith(JSON.stringify(state));
      expect(resumeRestoredGameState).toHaveBeenCalledOnce();
      expect(clearGameStateJs).toHaveBeenCalledOnce();
      expect(eligibleLocalCheckpointsJs).not.toHaveBeenCalled();
      expect(captureLocalCheckpointJs).not.toHaveBeenCalled();
      expect(observer.admitted).toHaveBeenCalledOnce();
      expect(observer.settled).toHaveBeenCalledExactlyOnceWith({ kind: "unknown" });
    });

    it.each(["start", "resume"] as const)("clears a refused continuation so a P2P host can %s on the same fallback engine", async (kind) => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      const continuation = "Player-resource change is not representable for player PlayerId(0)";
      let gamePresent = false;
      let installs = 0;
      restoreGameStateJs.mockImplementation(() => {
        gamePresent = true;
        installs += 1;
      });
      resumeRestoredGameState.mockImplementation(() => { throw continuation; });
      clearGameStateJs.mockImplementation(() => { gamePresent = false; });
      initializeMultiplayerHostGameJs.mockImplementation(() => {
        if (gamePresent) {
          return { error: true, engine_occupied: true, reasons: ["engine already holds a game"] };
        }
        gamePresent = true;
        return { events: [], log_entries: [] };
      });
      resumeMultiplayerHostState.mockImplementation(() => {
        if (gamePresent) {
          throw "resume_multiplayer_host_state refused: engine already initialized; call clear_game_state first";
        }
        gamePresent = true;
        return {
          presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
          snapshot: { state, legalResult: buildLegalActionsResult() },
        };
      });
      try {
        const refusal = await adapter.resumeLocalGame(state, [], () => true)
          .then(() => undefined, (error: unknown) => error);
        expect(refusal).toBeInstanceOf(EngineRestoreRefusal);
        expect(refusal).toMatchObject({ message: continuation });
        expect(clearGameStateJs).toHaveBeenCalledOnce();
        expect(gamePresent).toBe(false);

        const hostFailure = kind === "start"
          ? await adapter.initializeMultiplayerHostGame({ player: { main_deck: ["Mountain"] } }, undefined, 2)
            .then(() => undefined, (error: unknown) => error)
          : await adapter.resumeMultiplayerHostState(state)
            .then(() => undefined, (error: unknown) => error);
        expect(hostFailure).toBeUndefined();
        expect(gamePresent).toBe(true);
        expect(installs).toBe(1);
        expect(clearGameStateJs).toHaveBeenCalledOnce();
      } finally {
        restoreGameStateJs.mockReset();
        resumeRestoredGameState.mockReset();
        clearGameStateJs.mockReset();
        initializeMultiplayerHostGameJs.mockReset();
        resumeMultiplayerHostState.mockReset();
      }
    });

    it.each(["start", "resume"] as const)("clears the game a superseded resume left when the next is refused, so a host can %s", async (kind) => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      // Resume A installed, was superseded and skipped its own cleanup.
      let gamePresent = true;
      restoreGameStateJs.mockImplementation(() => { throw "Failed to restore GameState: refused"; });
      clearGameStateJs.mockImplementation(() => { gamePresent = false; });
      initializeMultiplayerHostGameJs.mockImplementation(() => {
        if (gamePresent) {
          return { error: true, engine_occupied: true, reasons: ["engine already holds a game"] };
        }
        return { events: [], log_entries: [] };
      });
      resumeMultiplayerHostState.mockImplementation(() => {
        if (gamePresent) {
          throw "resume_multiplayer_host_state refused: engine already initialized; call clear_game_state first";
        }
        return {
          presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
          snapshot: { state, legalResult: buildLegalActionsResult() },
        };
      });
      try {
        const refusal = await adapter.resumeLocalGame(state, [], () => true)
          .then(() => undefined, (error: unknown) => error);
        expect(refusal).toBeInstanceOf(EngineRestoreRefusal);

        const hostFailure = kind === "start"
          ? await adapter.initializeMultiplayerHostGame({ player: { main_deck: ["Mountain"] } }, undefined, 2)
            .then(() => undefined, (error: unknown) => error)
          : await adapter.resumeMultiplayerHostState(state)
            .then(() => undefined, (error: unknown) => error);
        expect(hostFailure).toBeUndefined();
      } finally {
        restoreGameStateJs.mockReset();
        clearGameStateJs.mockReset();
        initializeMultiplayerHostGameJs.mockReset();
        resumeMultiplayerHostState.mockReset();
      }
    });

    it.each([
      ["keeps nothing of an accepted admission", false, 1],
      ["clears nothing when the engine refuses an admission", true, 0],
    ] as const)("%s", async (_, refused, clears) => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      if (refused) importGameStateJs.mockImplementationOnce(() => { throw "restore_game_state refused: undo is disabled in multiplayer sessions"; });
      const failure = await adapter.restoreState(state, "admission").then(() => undefined, (error: unknown) => error);
      expect(failure !== undefined).toBe(refused);
      expect(importGameStateJs).toHaveBeenCalledExactlyOnceWith(JSON.stringify(state));
      expect(clearGameStateJs).toHaveBeenCalledTimes(clears);
    });

    it("checks the proven fallback installation in the reset queue before clearing", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      const observer = { admitted: vi.fn(), settled: vi.fn<(execution: LocalResumeExecution) => void>() };
      getGameStateJs.mockReturnValueOnce(state);
      localGamePositionJs.mockReturnValueOnce({ ...localPosition, resumable: false });
      getLegalActionsForViewerJs.mockReturnValueOnce(buildLegalActionsResult());
      resumeRestoredGameState.mockReturnValueOnce(presentation);
      eligibleLocalCheckpointsJs.mockReturnValueOnce([]);

      await expect(adapter.resumeLocalGame(state, [], () => true, undefined, undefined, observer))
        .resolves.toMatchObject({ kind: "installed" });
      expect(observer.admitted).toHaveBeenCalledOnce();
      const execution = observer.settled.mock.calls[0]?.[0];
      if (execution?.kind !== "installed") throw new Error("No installed fallback proof");

      let live = localPosition;
      localGamePositionJs.mockImplementationOnce(() => live)
        .mockImplementationOnce(() => { throw new Error("NOT_INITIALIZED: no game state"); })
        .mockReturnValueOnce(null)
        .mockReturnValueOnce(localPosition);
      const staleReset = execution.clearIfCurrent();
      expect(localGamePositionJs).toHaveBeenCalledOnce();
      live = { ...localPosition, installation: "successor" };
      await expect(staleReset).resolves.toBe(false);
      await expect(execution.clearIfCurrent()).resolves.toBe(false);
      await expect(execution.clearIfCurrent()).resolves.toBe(false);
      expect(clearGameStateJs).not.toHaveBeenCalled();
      await expect(execution.clearIfCurrent()).resolves.toBe(true);
      expect(clearGameStateJs).toHaveBeenCalledExactlyOnceWith();
      await expect(adapter.resetGameState()).resolves.toBeUndefined();
      expect(clearGameStateJs).toHaveBeenCalledTimes(2);
    });

    it.each(["clears stale", "keeps matching"] as const)("%s non-default preferences during fallback recovery", async (scenario) => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      const clearing = scenario === "clears stale";
      const savedPreferences: LocalResumePreferences = {
        priorityPassingMode: "FullControl",
        phaseStops: [{ phase: "Upkeep", scope: "OwnTurn" }],
      };
      const preferences: LocalResumePreferences = clearing
        ? { priorityPassingMode: "Standard", phaseStops: [] }
        : savedPreferences;
      let mode = savedPreferences.priorityPassingMode;
      let stops = [...savedPreferences.phaseStops];
      const currentState = () => ({
        ...state,
        priority_passing_modes: { [PLAYER_ID]: mode },
        phase_stops: { [PLAYER_ID]: stops },
      });
      const saved = { state: currentState(), precast_shortcut_runtime: null };
      const restored = { ...localPosition, installation: "restored" };
      const after = clearing ? { ...restored, position: "cleared-settings" } : restored;
      const trace: string[] = [];
      localGamePositionJs.mockImplementationOnce(() => { throw new Error("NOT_INITIALIZED: no state"); })
        .mockReturnValueOnce(restored).mockReturnValueOnce(after);
      restoreGameStateJs.mockImplementationOnce(() => { trace.push("restore"); });
      getGameStateJs.mockImplementationOnce(() => { trace.push("read"); return { state: currentState(), derived: {} }; })
        .mockImplementationOnce(() => { trace.push("pair"); return { state: currentState(), derived: {} }; });
      if (clearing) {
        const applied = { status: "applied", result: { events: [], log_entries: [] } };
        submitActionJs.mockImplementationOnce(() => {
          trace.push("mode");
          mode = preferences.priorityPassingMode;
          return applied;
        }).mockImplementationOnce(() => {
          trace.push("stops");
          stops = [...preferences.phaseStops];
          return applied;
        });
      }
      resumeRestoredGameState.mockImplementationOnce(() => {
        trace.push("resume");
        expect(mode).toBe(preferences.priorityPassingMode);
        expect(stops).toEqual(preferences.phaseStops);
        return presentation;
      });
      eligibleLocalCheckpointsJs.mockReturnValueOnce([0]);
      captureLocalCheckpointJs.mockImplementationOnce(() => ({
        kind: "captured", context: after, json: JSON.stringify({ ...saved, state: currentState() }),
      }));

      const installed = await adapter.resumeLocalGame(saved, [saved], () => true,
        { installation: localPosition.installation }, () => preferences);

      expect(trace).toEqual(["restore", "read", ...(clearing ? ["mode", "stops"] : []), "resume", "pair"]);
      expect(submitActionJs.mock.calls).toEqual(clearing ? [
        [PLAYER_ID, { type: "SetPriorityPassingMode", data: { mode: "Standard" } }],
        [PLAYER_ID, { type: "SetPhaseStops", data: { stops: [] } }],
      ] : []);
      expect(captureLocalCheckpointJs).toHaveBeenCalledExactlyOnceWith(after.position);
      const finalState = currentState();
      expect(installed).toMatchObject({ kind: "installed", result: {
        snapshot: { state: { ...finalState, derived: {} }, localPosition: after },
        eligible: [0], positionUnchanged: !clearing,
        persistence: { kind: "captured", captured: { ...saved, state: finalState } },
      } });
    });

    it("keeps the usable fallback installation visible after the actual export rejects", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      getGameStateJs.mockReturnValueOnce(state);
      localGamePositionJs.mockReturnValueOnce(localPosition);
      getLegalActionsForViewerJs.mockReturnValueOnce(buildLegalActionsResult());
      resumeRestoredGameState.mockReturnValueOnce(presentation);
      eligibleLocalCheckpointsJs.mockReturnValueOnce([0]);
      captureLocalCheckpointJs.mockImplementationOnce(() => { throw new Error("serialization refused"); });

      await expect(adapter.resumeLocalGame(state, [state], () => true)).resolves.toMatchObject({
        kind: "installed",
        result: { snapshot: { state, localPosition }, eligible: [0], persistence: { kind: "failed", message: "serialization refused" } },
      });
      expect(restoreGameStateJs).toHaveBeenCalledExactlyOnceWith(JSON.stringify(state));
      expect(captureLocalCheckpointJs).toHaveBeenCalledExactlyOnceWith(localPosition.position);
    });

    it("normalizes the actual disposition of a physically rejected fallback action before delivering its reply", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      const rejection = {
        code: "invalid_interaction_response",
        disposition: "invalid",
        message: "No priority",
        related_object_ids: [],
      };
      const repaired = { ...localPosition, position: "repaired" };
      submitActionJs.mockReturnValueOnce({ status: "rejected", rejection });
      localGamePositionJs.mockReturnValueOnce(localPosition).mockReturnValueOnce(repaired);
      const callbacks = { admit: () => true, posted: vi.fn(), settled: vi.fn(), failed: vi.fn() };
      const result = await adapter.mutateLocal({
        command: { kind: "action", actor: 0, action: { type: "PassPriority" } },
        installation: localPosition.installation,
        captureBefore: false,
      }, callbacks);
      expect(callbacks.posted).toHaveBeenCalledOnce();
      expect(callbacks.settled).toHaveBeenCalledExactlyOnceWith(result);
      expect(callbacks.failed).not.toHaveBeenCalled();
      expect(result).toMatchObject({ kind: "completed", before: localPosition, after: repaired, outcome: { status: "rejected", rejection } });
      expect(getGameStateJs).not.toHaveBeenCalled();
    });

    it("keeps a settled fallback contest accepted when its paired presentation cannot be read", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      const after = { ...localPosition, position: "settled" };
      localGamePositionJs.mockReturnValueOnce(localPosition).mockReturnValueOnce(after);
      getGameStateJs.mockImplementationOnce(() => { throw new Error("Injected snapshot read failure"); });
      const settled = { step: "Settled", events: [], log_entries: [], contest: null };
      driveContestJs.mockReturnValueOnce(settled);
      const callbacks = { admit: () => true, posted: vi.fn(), settled: vi.fn(), failed: vi.fn() };

      const result = await adapter.mutateLocal({
        command: { kind: "contest", nowMs: 100, aiPlayers: [], awayPlayers: [], clicks: [] },
        installation: localPosition.installation,
        captureBefore: false,
      }, callbacks);
      expect(callbacks.posted).toHaveBeenCalledOnce();
      expect(callbacks.settled).toHaveBeenCalledExactlyOnceWith(result);
      expect(callbacks.failed).not.toHaveBeenCalled();
      expect(result).toMatchObject({
        kind: "completed", before: localPosition, after, outcome: { status: "contest", result: settled },
        pair: { kind: "failed", message: "Injected snapshot read failure" },
      });
    });

    it("uses the same scoped Undo for the terminal and successful fallback dispositions", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      undoToCheckpointJs.mockReturnValueOnce({ status: "gameEnded" }).mockReturnValueOnce({ status: "restored" });
      const checkpoint = { state: { state }, scope: localPosition.scope! };
      await expect(adapter.undoToCheckpoint(checkpoint)).resolves.toEqual({ status: "gameEnded" });
      await expect(adapter.undoToCheckpoint(checkpoint)).resolves.toEqual({ status: "restored" });
      expect(undoToCheckpointJs.mock.calls).toEqual([
        [JSON.stringify(checkpoint.state), checkpoint.scope],
        [JSON.stringify(checkpoint.state), checkpoint.scope],
      ]);
      expect(restoreGameStateJs).not.toHaveBeenCalled();
    });

    it("routes the debug turn restore to its own engine admission", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      restoreTurnCheckpointJs.mockReturnValueOnce({ status: "restored" });
      const checkpoint = { state: { state }, scope: localPosition.scope! };
      await expect(adapter.undoToCheckpoint(checkpoint, "turnStart")).resolves.toEqual({ status: "restored" });
      expect(restoreTurnCheckpointJs).toHaveBeenCalledExactlyOnceWith(JSON.stringify(checkpoint.state), checkpoint.scope);
      expect(undoToCheckpointJs).not.toHaveBeenCalled();
    });

    it("keeps the checkpoint before an action only when the engine calls it an Undo step", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      await adapter.initialize();
      const captured = { kind: "captured", context: localPosition, json: JSON.stringify({ state }) };
      const after = { ...localPosition, position: "after" };
      const mutate = (action: GameAction) => {
        localGamePositionJs.mockReturnValueOnce(localPosition).mockReturnValueOnce(after);
        submitActionJs.mockReturnValueOnce({ status: "applied", result: { events: [] } });
        return adapter.mutateLocal!({
          command: { kind: "action", actor: 0, action },
          installation: localPosition.installation,
          captureBefore: true,
        }, { admit: () => true, posted: vi.fn(), settled: vi.fn(), failed: vi.fn() });
      };
      isLocalUndoStepJs.mockReturnValueOnce(false);
      captureLocalCheckpointJs.mockReturnValue(captured);
      const reorder: GameAction = { type: "ReorderHand", data: { order: [] } };
      await expect(mutate(reorder)).resolves.toMatchObject({ kind: "completed", checkpoint: undefined });
      expect(isLocalUndoStepJs).toHaveBeenLastCalledWith(reorder);
      expect(captureLocalCheckpointJs).not.toHaveBeenCalled();

      isLocalUndoStepJs.mockReturnValueOnce(true);
      const untap: GameAction = { type: "UntapLandForMana", data: { object_id: 10 } };
      await expect(mutate(untap)).resolves.toMatchObject({ kind: "completed", checkpoint: { state: { state } } });
      expect(captureLocalCheckpointJs).toHaveBeenCalledExactlyOnceWith(localPosition.position);
    });

    it("classifies loss while capturing separately from a typed stale position", async () => {
      await adapter.initialize();
      mockWorkerClient.captureLocalCheckpoint
        .mockResolvedValueOnce({ kind: "stale" })
        .mockRejectedValueOnce(new Error("NOT_INITIALIZED: capture_local_checkpoint"));
      await expect(adapter.captureLocalCheckpoint("old-position")).resolves.toEqual({ kind: "stale" });
      await expect(adapter.captureLocalCheckpoint("new-position")).rejects.toMatchObject({ code: AdapterErrorCode.STATE_LOST });
    });
  });

  describe("resumeMultiplayerHostState", () => {
    it("loads the card database then resumes on the worker", async () => {
      await adapter.initialize();
      const mockState = buildGameState({
        turn_number: 3,
        phase: "PreCombatMain",
        players: [],
      });

      await adapter.resumeMultiplayerHostState(mockState);
      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
      expect(mockWorkerClient.resumeMultiplayerHostState).toHaveBeenCalledWith(
        JSON.stringify(mockState),
        PLAYER_ID,
      );
      expect(mockWorkerClient.loadCardDbFromUrl.mock.invocationCallOrder[0])
        .toBeLessThan(
          mockWorkerClient.resumeMultiplayerHostState.mock.invocationCallOrder[0],
        );
    });

    it("throws when the card database fails to load and does not resume", async () => {
      await adapter.initialize();
      mockWorkerClient.loadCardDbFromUrl.mockRejectedValueOnce(new Error("boom"));
      const mockState = buildGameState({
        turn_number: 3,
        phase: "PreCombatMain",
        players: [],
      });

      await expect(adapter.resumeMultiplayerHostState(mockState)).rejects.toThrow(
        "Card database failed to load",
      );
      expect(adapter.cardDbLoaded).toBe(false);
      expect(mockWorkerClient.resumeMultiplayerHostState).not.toHaveBeenCalled();
    });

    it("propagates a queued main-thread fallback resume failure", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      resumeMultiplayerHostState.mockImplementationOnce(() => {
        throw new Error("resume failed");
      });
      await adapter.initialize();

      await expect(adapter.resumeMultiplayerHostState(buildGameState())).rejects.toThrow(
        "resume failed",
      );
      expect(resumeMultiplayerHostState).toHaveBeenCalledOnce();
    });
  });

  describe("local-seat legal actions", () => {
    const seatList = { actions: [], autoPassRecommended: false, seat: PLAYER_ID };

    it("asks the worker for the local seat's own list on every read", async () => {
      await adapter.initialize();
      mockWorkerClient.getSnapshot.mockResolvedValue({
        state: buildGameState(),
        legalResult: seatList,
      });

      await adapter.getLegalActions();
      await adapter.getSnapshot();
      await adapter.resumeRestoredGameState();
      await adapter.resumeMultiplayerHostState(buildGameState());

      expect(mockWorkerClient.getLegalActions).toHaveBeenCalledWith(PLAYER_ID);
      expect(mockWorkerClient.getSnapshot).toHaveBeenCalledWith(PLAYER_ID);
      expect(mockWorkerClient.resumeRestoredGameState).toHaveBeenCalledWith(PLAYER_ID);
      expect(mockWorkerClient.resumeMultiplayerHostState).toHaveBeenCalledWith(
        expect.any(String),
        PLAYER_ID,
      );
    });

    it("main-thread fallback reads the viewer-scoped export, never the seat-agnostic one", async () => {
      mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
      getLegalActionsForViewerJs.mockReturnValue(seatList);
      resumeRestoredGameState.mockReturnValue({
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      });
      resumeMultiplayerHostState.mockReturnValue({
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      });
      await adapter.initialize();

      const lists = [
        await adapter.getLegalActions(),
        (await adapter.getSnapshot()).legalResult,
        (await adapter.resumeRestoredGameState()).snapshot.legalResult,
        (await adapter.resumeMultiplayerHostState(buildGameState())).snapshot.legalResult,
      ];

      expect(lists).toEqual(Array(4).fill(seatList));
      expect(getLegalActionsForViewerJs).toHaveBeenCalledTimes(4);
      expect(getLegalActionsForViewerJs).toHaveBeenCalledWith(PLAYER_ID);
      expect(getLegalActionsJs).not.toHaveBeenCalled();
    });
  });

  describe("resumeRestoredGameState", () => {
    it("returns the engine-authored presentation with its matching snapshot", async () => {
      await adapter.initialize();

      const resumed = await adapter.resumeRestoredGameState();

      expect(mockWorkerClient.resumeRestoredGameState).toHaveBeenCalledOnce();
      expect(resumed.presentation).toMatchObject({
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
      });
      expect(resumed.snapshot.state.turn_number).toBe(3);
    });
  });

  describe("applySeatMutation", () => {
    it("does not load the card database", async () => {
      await adapter.initialize();

      const mutation = JSON.stringify({ type: "AddAiSeat", difficulty: "Medium" });
      await adapter.applySeatMutation("{}", mutation);

      expect(mockWorkerClient.applySeatMutation).toHaveBeenCalledWith("{}", mutation);
      // Seat mutations are a pure reducer over the passed-in seat state plus the
      // static starter-deck table; the engine re-resolves against CARD_DB at
      // `initializeGame`. Warming it here would put a second full card database
      // in memory for every lobby seat change.
      expect(mockWorkerClient.loadCardDbFromUrl).not.toHaveBeenCalled();
      expect(adapter.cardDbLoaded).toBe(false);
    });
  });

  describe("initializeGame", () => {
    it("delegates to worker client with seed", async () => {
      await adapter.initialize();
      const result = await adapter.initializeGame();
      expect(result.events).toEqual([{ type: "GameStarted" }]);
      expect(mockWorkerClient.initializeGame).toHaveBeenCalledOnce();
    });

    it("loads card database when deck data is provided", async () => {
      await adapter.initialize();
      await adapter.initializeGame({ decks: [] });
      expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledOnce();
    });
  });

  async function fallbackAdapter(): Promise<WasmAdapter> {
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    const fallback = new WasmAdapter();
    await fallback.initialize();
    return fallback;
  }

  describe("main-thread fallback combo loading", () => {
    it("initializeGame awaits the combo table before calling the engine", async () => {
      let tableLoaded!: (outcome: "loaded") => void;
      ensureComboTable.mockReturnValue(new Promise((resolve) => {
        tableLoaded = resolve;
      }));
      const fallback = await fallbackAdapter();

      const started = fallback.initializeGame();
      await vi.waitFor(() => expect(ensureComboTable).toHaveBeenCalled());
      expect(fallbackWasm.initializeGame).not.toHaveBeenCalled();

      tableLoaded("loaded");
      await expect(started).resolves.toEqual({ events: [], log_entries: [] });
      expect(fallbackWasm.initializeGame).toHaveBeenCalledOnce();
    });

    it("an unavailable combo table does not block initializeGame", async () => {
      ensureComboTable.mockResolvedValue("unavailable");
      const fallback = await fallbackAdapter();

      await expect(fallback.initializeGame()).resolves.toEqual({
        events: [],
        log_entries: [],
      });

      expect(fallbackWasm.initializeGame).toHaveBeenCalledOnce();
    });

    it("initializeMultiplayerHostGame awaits the combo table before calling the engine", async () => {
      let tableLoaded!: (outcome: "loaded") => void;
      ensureComboTable.mockReturnValue(new Promise((resolve) => {
        tableLoaded = resolve;
      }));
      const fallback = await fallbackAdapter();

      const started = fallback.initializeMultiplayerHostGame();
      await vi.waitFor(() => expect(ensureComboTable).toHaveBeenCalled());
      expect(initializeMultiplayerHostGameJs).not.toHaveBeenCalled();

      tableLoaded("loaded");
      await expect(started).resolves.toEqual({ events: [], log_entries: [] });
      expect(initializeMultiplayerHostGameJs).toHaveBeenCalledOnce();
    });
  });

  describe("main-thread fallback submissions", () => {
    it("submitAction unwraps the engine outcome to its events", async () => {
      const events: GameEvent[] = [{ type: "PriorityPassed", data: { player_id: 0 } } as unknown as GameEvent];
      submitActionJs.mockReturnValueOnce({
        status: "applied",
        result: { events, log_entries: [{ line: "passed" }] },
      });
      const fallback = await fallbackAdapter();

      await expect(fallback.submitAction({ type: "PassPriority" }, PLAYER_ID)).resolves.toEqual({
        events,
        log_entries: [{ line: "passed" }],
      });
      expect(submitActionJs).toHaveBeenCalledWith(PLAYER_ID, { type: "PassPriority" });
    });

    it("submitInteraction carries the engine's events and is_saying marker", async () => {
      fallbackSubmitInteraction.mockReturnValue({
        status: "applied",
        result: { events: [{ type: "PhraseSaid", phrase: "Toy Boat" }], log_entries: [] },
        is_saying: true,
      });
      const fallback = await fallbackAdapter();
      const submission: InteractionSubmission = {
        interactionId: "fallback-saying" as InteractionId,
        response: { type: "choose", data: { choiceId: "say" as InteractionChoiceId } },
      };

      await expect(fallback.submitInteraction(submission, PLAYER_ID, 1234)).resolves.toEqual({
        events: [{ type: "PhraseSaid", phrase: "Toy Boat" }],
        log_entries: [],
        is_saying: true,
      });
      expect(fallbackSubmitInteraction).toHaveBeenCalledWith(PLAYER_ID, submission, 1234);

      // An ordinary event-bearing choice keeps its events and the engine's
      // false marker, exactly as the worker route answers it.
      const declined = [{ type: "ZoneChanged", data: { object_id: 9 } } as unknown as GameEvent];
      fallbackSubmitInteraction.mockReturnValue({
        status: "applied",
        result: { events: declined, log_entries: [] },
        is_saying: false,
      });
      await expect(fallback.submitInteraction(submission, PLAYER_ID, 1300)).resolves.toEqual({
        events: declined,
        log_entries: [],
        is_saying: false,
      });
    });

    it("previewManaPayment returns the engine's source list", async () => {
      fallbackPreviewManaPayment.mockReturnValue({ status: "applied", result: [11, 22] });
      const fallback = await fallbackAdapter();

      await expect(fallback.previewManaPayment({ type: "PassPriority" }, PLAYER_ID)).resolves.toEqual([11, 22]);
      expect(fallbackPreviewManaPayment).toHaveBeenCalledWith(PLAYER_ID, { type: "PassPriority" });
    });
  });

  describe("getEngineClient", () => {
    it("returns null before initialization", () => {
      expect(adapter.getEngineClient()).toBeNull();
    });

    it("returns the worker client after initialization", async () => {
      await adapter.initialize();
      expect(adapter.getEngineClient()).toBe(mockWorkerClient);
    });
  });

});

/**
 * The device predicate is module-private and reads `navigator` on every call,
 * so both branches are driven here by redefining the properties it reads (same
 * technique as `PermanentCard.test.tsx`). Without this, the shared-engine path
 * would only ever run on the devices we cannot test.
 */
describe("getHostAdapter", () => {
  const realUserAgent = navigator.userAgent;

  function setMemoryConstrained(constrained: boolean): void {
    Object.defineProperty(navigator, "userAgent", {
      configurable: true,
      value: constrained
        ? "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15"
        : realUserAgent,
    });
    Object.defineProperty(navigator, "maxTouchPoints", { configurable: true, value: 0 });
  }

  beforeEach(() => {
    vi.clearAllMocks();
  });

  afterEach(() => {
    setMemoryConstrained(false);
    // `dispose()` nulls the singleton, so a leaked shared adapter cannot
    // cross-talk into the next test.
    getSharedAdapter().dispose();
  });

  it("hands the host the tab's shared engine on a memory-constrained device", () => {
    setMemoryConstrained(true);
    expect(getHostAdapter()).toBe(getSharedAdapter());
  });

  it("gives the host its own engine everywhere else", () => {
    setMemoryConstrained(false);
    const host = getHostAdapter();
    expect(host).not.toBe(getSharedAdapter());
    host.dispose();
  });
});

describe("releaseHostSession", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  afterEach(() => {
    getSharedAdapter().dispose();
  });

  it("keeps the shared worker and its card database, clearing only what the host installed", async () => {
    const shared = getSharedAdapter();
    await shared.warmCardDatabase();
    expect(shared.cardDbLoaded).toBe(true);

    await shared.releaseHostSession(true);

    expect(getSharedAdapter()).toBe(shared);
    expect(shared.cardDbLoaded).toBe(true);
    expect(mockWorkerClient.dispose).not.toHaveBeenCalled();
    expect(mockWorkerClient.setMultiplayerMode).toHaveBeenCalledWith(false);
    expect(mockWorkerClient.resetGame).toHaveBeenCalledOnce();
    expect(mockWorkerClient.setMultiplayerMode.mock.invocationCallOrder[0])
      .toBeLessThan(mockWorkerClient.resetGame.mock.invocationCallOrder[0]);
  });

  it("clears the claimed shared main-thread fallback through its runtime queue", async () => {
    const shared = getSharedAdapter();
    const owner = createHostSessionOwner();
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await shared.initialize();
    await shared.initializeMultiplayerHostGame(undefined, undefined, undefined, undefined, undefined, owner);

    await shared.releaseHostSession(true, owner);

    expect(setMultiplayerModeJs).toHaveBeenCalledWith(false);
    expect(clearGameStateJs).toHaveBeenCalledOnce();
    expect(getSharedAdapter()).toBe(shared);
  });

  it("records ownership when restoring a main-thread fallback host", async () => {
    const host = new WasmAdapter();
    const owner = createHostSessionOwner();
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    resumeMultiplayerHostState.mockReturnValueOnce({
      presentation: {
        outcome: "noop",
        automatedResolutionCount: 0,
        omittedEventCount: 0,
        logEntries: [],
      },
      snapshot: {
        state: buildGameState(),
        legalResult: { actions: [], autoPassRecommended: false },
      },
    });
    await host.initialize();
    await host.resumeMultiplayerHostState(buildGameState(), owner);

    await host.releaseHostSession(true, owner);

    expect(setMultiplayerModeJs).toHaveBeenCalledWith(false);
    expect(clearGameStateJs).toHaveBeenCalledOnce();
  });

  it("leaves an unclaimed main-thread fallback untouched", async () => {
    const shared = getSharedAdapter();
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await shared.initialize();

    await shared.releaseHostSession(false);

    expect(setMultiplayerModeJs).not.toHaveBeenCalled();
    expect(clearGameStateJs).not.toHaveBeenCalled();
  });

  it("leaves the shared engine completely untouched when the host never claimed it", async () => {
    const shared = getSharedAdapter();
    await shared.initialize();

    await shared.releaseHostSession(false);

    expect(mockWorkerClient.setMultiplayerMode).not.toHaveBeenCalled();
    expect(mockWorkerClient.resetGame).not.toHaveBeenCalled();
    expect(mockWorkerClient.dispose).not.toHaveBeenCalled();
  });

  it("releases a private worker in queue order before disposing it", async () => {
    const host = new WasmAdapter();
    await host.initialize();

    await host.releaseHostSession(true);

    expect(mockWorkerClient.dispose).toHaveBeenCalledOnce();
    await expect(host.getState()).rejects.toThrow(AdapterError);
    expect(mockWorkerClient.setMultiplayerMode).toHaveBeenCalledWith(false);
    expect(mockWorkerClient.resetGame).toHaveBeenCalledOnce();
    expect(mockWorkerClient.resetGame.mock.invocationCallOrder[0])
      .toBeLessThan(mockWorkerClient.dispose.mock.invocationCallOrder[0]);
  });

  it("clears a claimed private main-thread fallback before disposing it", async () => {
    const host = new WasmAdapter();
    const owner = createHostSessionOwner();
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await host.initialize();
    await host.initializeMultiplayerHostGame(undefined, undefined, undefined, undefined, undefined, owner);

    await host.releaseHostSession(true, owner);

    expect(setMultiplayerModeJs).toHaveBeenCalledWith(false);
    expect(clearGameStateJs).toHaveBeenCalledOnce();
    expect(mockWorkerClient.dispose).toHaveBeenCalledOnce();
    await expect(host.getState()).rejects.toThrow(AdapterError);
  });

  it.each(["worker", "main-thread fallback"])("clears a called-off private host's game and can host again, %s", async (runtime) => {
    const host = new WasmAdapter();
    if (runtime !== "worker") mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await host.initialize();
    const install = (owner: ReturnType<typeof createHostSessionOwner>) =>
      host.initializeMultiplayerHostGame(undefined, undefined, undefined, undefined, undefined, owner);
    const owner = createHostSessionOwner();
    await install(owner);

    await host.clearHostedGame(owner);

    const [flag, state] = runtime === "worker"
      ? [mockWorkerClient.setMultiplayerMode, mockWorkerClient.resetGame]
      : [setMultiplayerModeJs, clearGameStateJs];
    expect(flag).toHaveBeenCalledWith(false);
    expect(state).toHaveBeenCalledOnce();
    // A disposed adapter would refuse this as not initialized.
    await install(createHostSessionOwner());
    host.dispose();
  });

  it("does not let a stale fallback release clear a newer host generation", async () => {
    const shared = getSharedAdapter();
    const firstOwner = createHostSessionOwner();
    const secondOwner = createHostSessionOwner();
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await shared.initialize();
    await shared.initializeMultiplayerHostGame(undefined, undefined, undefined, undefined, undefined, firstOwner);
    await shared.initializeMultiplayerHostGame(undefined, undefined, undefined, undefined, undefined, secondOwner);

    await shared.releaseHostSession(true, firstOwner);
    await shared.resetGameState();

    expect(setMultiplayerModeJs).not.toHaveBeenCalled();
    expect(clearGameStateJs).not.toHaveBeenCalled();

    await shared.releaseHostSession(true, secondOwner);

    expect(setMultiplayerModeJs).toHaveBeenCalledWith(false);
    expect(clearGameStateJs).toHaveBeenCalledOnce();
  });
});

const request = {
  requestId: "req-1" as InteractionPreviewRequest["requestId"],
  interactionId: "int-1" as InteractionPreviewRequest["interactionId"],
  response: { type: "shortcut", data: { decision: { type: "acceptSuggested" }, pins: [] } },
} as InteractionPreviewRequest;

const answer = {
  requestId: request.requestId,
  interactionId: request.interactionId,
  status: { type: "confirmable" },
  progress: { selected: 1, minimum: 1, maximum: 1, aggregate: null, confirmable: true },
  outcome: "advanced",
  summaries: [],
  shortcutPreview: {
    count: 4,
    entries: [{ family: "life", player: 2, amount: -8 }],
    allocation: [{ choiceId: "int-1.k0", amount: 3 }, { choiceId: "int-1.k1", amount: 1 }],
  },
} as unknown as InteractionPreview;

const viewerTransitionEvents: GameEvent[] = [{ type: "GameStarted" }];

describe("WasmAdapter.getViewerTransitionSnapshot", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it.each([undefined, 0, 2])("forwards the engine-owned snapshot through the worker boundary (normal total=%s)", async (normalTotal) => {
    const rawState = buildGameState({
      turn_number: 4,
      phase: "PreCombatMain",
      waiting_for: digChoiceFixture as WaitingFor,
    });
    const derived = normalTotal === undefined ? {} : { combat_damage_normal_total: normalTotal };
    const snapshot = {
      state: { state: rawState, derived: { ...derived } },
      actions: [],
      autoPassRecommended: false,
      events: viewerTransitionEvents,
    };
    mockWorkerClient.getViewerTransitionSnapshot.mockResolvedValue(snapshot);
    const adapter = new WasmAdapter();
    await adapter.initialize();

    const result = await adapter.getViewerTransitionSnapshot(1, viewerTransitionEvents);

    expect(mockWorkerClient.getViewerTransitionSnapshot).toHaveBeenCalledExactlyOnceWith(
      1,
      viewerTransitionEvents,
    );
    expect(result.events).toEqual(viewerTransitionEvents);
    expect(result.state).toMatchObject(rawState);
    expect(result.state.derived).toEqual(derived);
  });

  it("carries a populated teammates map through the worker boundary", async () => {
    const rawState = buildGameState({ turn_number: 6, phase: "PreCombatMain" });
    const teammates = { 0: [1], 1: [0], 2: [3], 3: [2] };
    const snapshot = {
      state: { state: rawState, derived: { teammates } },
      actions: [],
      autoPassRecommended: false,
      events: viewerTransitionEvents,
    };
    mockWorkerClient.getViewerTransitionSnapshot.mockResolvedValue(snapshot);
    const adapter = new WasmAdapter();
    await adapter.initialize();

    const result = await adapter.getViewerTransitionSnapshot(1, viewerTransitionEvents);

    // Characterization: the merge passes whole-object derived payloads, so a
    // populated map survives; the projection itself is proven engine-side.
    expect(result.state.derived?.teammates).toEqual(teammates);
  });

  it("carries own_touch unchanged through the worker and main-thread boundaries", async () => {
    const rawState = buildGameState({ turn_number: 6, phase: "PreCombatMain" });
    const ownTouch = { target: { object_id: 7, incarnation: 0 }, from_revision: 10 };
    const snapshot = {
      state: { state: rawState, derived: { state_revision: 11, own_touch: ownTouch } },
      actions: [],
      autoPassRecommended: false,
      events: viewerTransitionEvents,
    };
    mockWorkerClient.getViewerTransitionSnapshot.mockResolvedValue(snapshot);
    const adapter = new WasmAdapter();
    await adapter.initialize();

    const worker = await adapter.getViewerTransitionSnapshot(0, viewerTransitionEvents);
    expect(worker.state.derived?.own_touch).toEqual(ownTouch);

    getViewerTransitionSnapshotJs.mockReturnValue(snapshot);
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    const fallback = new WasmAdapter();
    await fallback.initialize();
    const mainThread = await fallback.getViewerTransitionSnapshot(0, viewerTransitionEvents);
    expect(mainThread.state.derived?.own_touch).toEqual(ownTouch);
  });

  it("uses the same typed boundary on the main-thread fallback", async () => {
    const rawState = buildGameState({ turn_number: 5, phase: "PostCombatMain" });
    getViewerTransitionSnapshotJs.mockReturnValue({
      state: { state: rawState, derived: {} },
      actions: [],
      autoPassRecommended: false,
      events: viewerTransitionEvents,
    });
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    const adapter = new WasmAdapter();
    await adapter.initialize();

    const result = await adapter.getViewerTransitionSnapshot(1, viewerTransitionEvents);

    expect(getViewerTransitionSnapshotJs).toHaveBeenCalledExactlyOnceWith(
      1,
      viewerTransitionEvents,
    );
    expect(mockWorkerClient.getViewerTransitionSnapshot).not.toHaveBeenCalled();
    expect(result.events).toEqual(viewerTransitionEvents);
    expect(result.state).toMatchObject(rawState);
  });
});

describe("WasmAdapter LLM decisions", () => {
  const clock = { wallMs: 1_700_000_000_000, monotonicMs: 4_321 };

  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("hands the worker the seat's settings revision and both clocks", async () => {
    const adapter = new WasmAdapter();
    await adapter.initialize();

    await adapter.buildLlmDecisionRequest("Medium", 1, "{}", "[]", 3, clock);
    await adapter.getAiActionProposalFromLlmResponse(1, "fp", 7, "Anthropic", 200, "{}", clock);

    expect(mockWorkerClient.buildLlmDecisionRequest).toHaveBeenCalledExactlyOnceWith(
      "Medium", 1, "{}", "[]", 3, clock,
    );
    expect(mockWorkerClient.getAiActionProposalFromLlmResponse).toHaveBeenCalledExactlyOnceWith(
      1, "fp", 7, "Anthropic", 200, "{}", clock,
    );
  });

  it("main-thread fallback hands the engine the revision and each clock in order", async () => {
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    buildLlmDecisionRequestJs.mockReturnValue({ fingerprint: "fp" });
    getAiActionProposalFromLlmResponseJs.mockReturnValue({ proposal: null });
    const adapter = new WasmAdapter();
    await adapter.initialize();

    await adapter.buildLlmDecisionRequest("Medium", 1, "{}", "[]", 3, clock);
    await adapter.getAiActionProposalFromLlmResponse(1, "fp", 7, "Anthropic", 200, "{}", clock);

    expect(buildLlmDecisionRequestJs).toHaveBeenCalledExactlyOnceWith(
      "Medium", 1, "{}", "[]", 3, clock.wallMs, clock.monotonicMs,
    );
    expect(getAiActionProposalFromLlmResponseJs).toHaveBeenCalledExactlyOnceWith(
      1, "fp", 7, "Anthropic", 200, "{}", clock.wallMs, clock.monotonicMs,
    );
    expect(mockWorkerClient.buildLlmDecisionRequest).not.toHaveBeenCalled();
  });
});

describe("WasmAdapter.canonicalCardNames", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("canonicalCardNames uses the main-thread fallback", async () => {
    canonicalCardNamesJs.mockReturnValue(["Revival // Revenge"]);
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    const adapter = new WasmAdapter();
    await adapter.initialize();

    const result = await adapter.canonicalCardNames(["Revival/Revenge"]);

    expect(canonicalCardNamesJs).toHaveBeenCalledExactlyOnceWith(["Revival/Revenge"]);
    expect(mockWorkerClient.canonicalCardNames).not.toHaveBeenCalled();
    expect(result).toEqual(["Revival // Revenge"]);
  });
});

describe("WasmAdapter.previewInteraction", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockWorkerClient.previewInteraction.mockResolvedValue(answer);
  });

  it("forwards the whole engine answer through the worker client", async () => {
    const adapter = new WasmAdapter();
    await adapter.initialize();

    const preview = await adapter.previewInteraction!(request, 1);

    expect(mockWorkerClient.previewInteraction).toHaveBeenCalledExactlyOnceWith(1, request);
    expect(preview).toEqual(answer);
    expect(preview.shortcutPreview?.entries).toEqual(answer.shortcutPreview?.entries);
    expect(preview.requestId).toBe(request.requestId);
  });

  it("round-trips an answer that carries no payload", async () => {
    const { shortcutPreview: _dropped, ...withoutPayload } = answer;
    mockWorkerClient.previewInteraction.mockResolvedValue(withoutPayload as InteractionPreview);
    const adapter = new WasmAdapter();
    await adapter.initialize();

    const preview = await adapter.previewInteraction!(request, 1);

    // Paired positive for the leg above: the adapter is forwarding the ANSWER, so it cannot be
    // passing the payload leg by having dropped everything else.
    expect(preview.shortcutPreview).toBeUndefined();
    expect(preview.requestId).toBe(request.requestId);
    expect(preview.status).toEqual({ type: "confirmable" });
  });

  it("carries the capability on the main-thread fallback too", async () => {
    previewInteractionJs.mockReturnValue({ status: "applied", result: answer });
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    const adapter = new WasmAdapter();
    await adapter.initialize();

    const preview = await adapter.previewInteraction!(request, 1);

    expect(previewInteractionJs).toHaveBeenCalledExactlyOnceWith(1, request);
    expect(mockWorkerClient.previewInteraction).not.toHaveBeenCalled();
    expect(preview).toEqual(answer);
  });

  it("surfaces a rejected fallback envelope as an AdapterError", async () => {
    previewInteractionJs.mockReturnValue({
      status: "rejected",
      rejection: {
        code: "invalid_interaction_response",
        disposition: "invalid",
        message: "That response is not valid.",
        related_object_ids: [],
      },
    });
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    const adapter = new WasmAdapter();
    await adapter.initialize();

    await expect(adapter.previewInteraction!(request, 1)).rejects.toBeInstanceOf(AdapterError);
  });
});

// ── The worker envelope's `type` literal, both ends. ─────────────────────────────────────────
//
// `request()` takes a `Record<string, unknown>` and the dispatch switch has no `default:`, so
// nothing in the compiler relates the string one end posts to the one the other end handles.
// This row reads both modules as TEXT and compares them; it proves `type`-literal agreement and
// never that either body runs.

/** Every `type` literal `EngineWorkerClient` posts through `request()`, typed or untyped. */
function postedMessageTypes(source: string): string[] {
  return Array.from(
    source.matchAll(/this\.request\b[^(]*\(\s*\{\s*type:\s*"([A-Za-z0-9_]+)"/g),
    (m) => m[1],
  );
}

/** Call sites, so a call shape the extractor cannot read reds the row instead of shrinking it. */
function requestCallSites(source: string): number {
  return Array.from(source.matchAll(/this\.request\b/g)).length;
}

/** The body of the dispatch `switch (msg.type)`, brace-matched. */
function dispatchSwitchBody(source: string): string | null {
  const at = source.indexOf("switch (msg.type)");
  if (at < 0) return null;
  const open = source.indexOf("{", at);
  let depth = 0;
  for (let i = open; i < source.length; i++) {
    if (source[i] === "{") depth++;
    else if (source[i] === "}" && --depth === 0) return source.slice(open + 1, i);
  }
  return null;
}

/** `case` labels at the dispatch switch's own brace depth. */
function handledMessageTypes(source: string): string[] {
  const body = dispatchSwitchBody(source);
  if (body === null) return [];
  const out: string[] = [];
  let depth = 0;
  for (const line of body.split("\n")) {
    if (depth === 0) {
      const m = /^\s*case "([A-Za-z0-9_]+)":/.exec(line);
      if (m) out.push(m[1]);
    }
    for (const c of line) depth += c === "{" ? 1 : c === "}" ? -1 : 0;
  }
  return out;
}

function lockstepVerdict(clientSource: string, workerSource: string) {
  const posted = postedMessageTypes(clientSource);
  const handled = new Set(handledMessageTypes(workerSource));
  return {
    walkedAll: posted.length === requestCallSites(clientSource),
    reach: ["previewInteraction", "submitInteraction"].filter((type) => posted.includes(type)),
    missing: [...new Set(posted.filter((type) => !handled.has(type)))],
  };
}

const isGreen = (verdict: ReturnType<typeof lockstepVerdict>): boolean =>
  verdict.walkedAll && verdict.missing.length === 0;

describe("worker message lockstep", () => {
  const adapterDir = dirname(fileURLToPath(import.meta.url));
  const clientSource = readFileSync(resolve(adapterDir, "..", "engine-worker-client.ts"), "utf8");
  const workerSource = readFileSync(resolve(adapterDir, "..", "engine-worker.ts"), "utf8");

  it("posts only message types the worker's dispatch switch handles", () => {
    const verdict = lockstepVerdict(clientSource, workerSource);

    // Each leg separately, so a failure names which one fell.
    expect(verdict.walkedAll).toBe(true);
    expect(verdict.reach).toEqual(["previewInteraction", "submitInteraction"]);
    expect(verdict.missing).toEqual([]);
  });

  const handledFirst = handledMessageTypes(workerSource)[0];
  const outsideDispatch = Array.from(
    workerSource.matchAll(/case "([A-Za-z0-9_]+)":/g),
    (m) => m[1],
  ).find((label) => !handledMessageTypes(workerSource).includes(label));

  const insertIntoDispatchBody = (source: string, snippet: string): string => {
    const at = source.indexOf("switch (msg.type)");
    const open = source.indexOf("{", at);
    return `${source.slice(0, open + 1)}${snippet}${source.slice(open + 1)}`;
  };

  it.each([
    [
      "a worker case misspelled relative to the posted literal",
      () => ({
        client: clientSource,
        worker: workerSource.replace(`case "${handledFirst}":`, `case "${handledFirst}Xx":`),
      }),
    ],
    [
      "an untyped post with no worker case",
      () => ({
        client: `${clientSource}\nvoid this.request({ type: "ghostUntypedMessage" });\n`,
        worker: workerSource,
      }),
    ],
    [
      "a posted type equal to a case in an unrelated switch",
      () => ({
        client: `${clientSource}\nvoid this.request<void>({ type: "${outsideDispatch}" });\n`,
        worker: workerSource,
      }),
    ],
    [
      "a case reachable only inside a nested switch",
      () => ({
        client: `${clientSource}\nvoid this.request<void>({ type: "nestedGhost" });\n`,
        worker: insertIntoDispatchBody(
          workerSource,
          [
            "",
            '      case "nestedGhostOuter": {',
            "        switch (msg.id) {",
            '          case "nestedGhost": {',
            "            break;",
            "          }",
            "        }",
            "        break;",
            "      }",
          ].join("\n"),
        ),
      }),
    ],
    [
      "a request call site the extractor cannot read",
      () => ({
        client: `${clientSource}\nvoid this.request<void>(unreadableMessage);\n`,
        worker: workerSource,
      }),
    ],
    [
      "a request-prefixed identifier paired with an unreadable call site",
      () => ({
        client:
          `${clientSource}\n` +
          `this.requestQueue.push({ type: "${handledFirst}" });\n` +
          `void this.request<void>(hiddenMessage);\n`,
        worker: workerSource,
      }),
    ],
  ])("refuses %s", (_name, mutate) => {
    const { client, worker } = mutate();

    // A mutation that changed nothing would pass as a silent no-op, so the control asserts it
    // landed before it asserts what it produced.
    expect(client !== clientSource || worker !== workerSource).toBe(true);
    expect(isGreen(lockstepVerdict(client, worker))).toBe(false);
  });
});

// ── The preview envelope's FIELD names, both ends. ───────────────────────────────────────────
//
// `request()` takes a `Record<string, unknown>`, so nothing relates the keys `EngineWorkerClient`
// posts to the ones `engine-worker.ts` reads off `msg`. The row above compares only the `type`
// literal. This one runs the REAL client method against a stubbed `Worker` and compares the keys
// it actually posts against the reads that case performs, taken from the worker module as text.
// It executes the client body only.

/** The distinct `msg.<field>` names one dispatch case reads. */
function caseFieldReads(workerSource: string, type: string): string[] {
  const body = dispatchSwitchBody(workerSource);
  if (body === null) return [];
  const at = body.indexOf(`case "${type}":`);
  if (at < 0) return [];
  let depth = 0;
  for (let i = body.indexOf("{", at); i < body.length; i++) {
    if (body[i] === "{") depth++;
    else if (body[i] === "}" && --depth === 0) {
      const reads = body.slice(at, i).matchAll(/\bmsg\.([A-Za-z0-9_]+)/g);
      return [...new Set(Array.from(reads, (m) => m[1]))];
    }
  }
  return [];
}

/** Captures what the client posts and lets a test reply, like the worker-client suite's stub. */
class StubWorker {
  static last: StubWorker | undefined;
  onmessage: ((e: MessageEvent) => void) | null = null;
  onerror: ((e: ErrorEvent) => void) | null = null;
  readonly posted: Array<Record<string, unknown>> = [];

  constructor() {
    StubWorker.last = this;
  }

  postMessage(msg: Record<string, unknown>): void {
    this.posted.push(msg);
  }

  terminate(): void {}

  replyResult(id: number, data: unknown): void {
    this.onmessage?.({ data: { type: "result", id, data } } as MessageEvent);
  }
}

describe("worker preview envelope", () => {
  const workerSource = readFileSync(
    resolve(dirname(fileURLToPath(import.meta.url)), "..", "engine-worker.ts"),
    "utf8",
  );

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("posts exactly the fields the worker's previewInteraction case reads", async () => {
    vi.stubGlobal("Worker", StubWorker);
    const { EngineWorkerClient: RealClient } = await vi.importActual<
      typeof import("../engine-worker-client")
    >("../engine-worker-client");
    const client = new RealClient();
    const worker = StubWorker.last!;

    const pending = client.previewInteraction(1, request);
    const posted = worker.posted[0];

    // Renaming a field on either side moves exactly one of these two sets.
    expect(new Set(Object.keys(posted))).toEqual(
      new Set(["type", ...caseFieldReads(workerSource, "previewInteraction")]),
    );
    expect(posted.actor).toBe(1);
    expect(posted.request).toEqual(request);

    worker.replyResult(posted.id as number, answer);

    await expect(pending).resolves.toEqual(answer);
    client.dispose();
  });
});

// ── Negotiated state-codec sessions ─────────────────────────────────────
//
// Sessions are decoder leases over one engine endpoint. These rows pin
// ownership: ids are per-open, one close never affects another session or a
// replacement runtime, and every facade releases only what it opened.

describe("WasmAdapter state-codec sessions", () => {
  let subject: WasmAdapter;

  beforeEach(() => {
    vi.clearAllMocks();
    subject = new WasmAdapter();
    getGameStateJs.mockReturnValue(buildGameState());
    getLegalActionsForViewerJs.mockReturnValue({ actions: [], autoPassRecommended: false });
  });

  afterEach(() => {
    vi.useRealTimers();
    subject.dispose();
  });

  it("declines a cold lease promptly, warms once, and opens a usable lease only on a later request", async () => {
    let finishInitialization!: () => void;
    mockWorkerClient.initialize.mockReturnValueOnce(
      new Promise<void>((resolve) => { finishInitialization = resolve; }),
    );
    let settled = false;
    const opening = subject.openStateCodecSession("ifReady").then((session) => {
      settled = true;
      return session;
    });
    try {
      await vi.waitFor(() => expect(settled).toBe(true));
      await expect(opening).resolves.toBeNull();
      await expect(subject.openStateCodecSession("ifReady")).resolves.toBeNull();
      expect(mockWorkerClient.initialize).toHaveBeenCalledOnce();
      expect(mockWorkerClient.openStateCodec).not.toHaveBeenCalled();
    } finally {
      finishInitialization();
      await subject.initialize();
    }
    expect(mockWorkerClient.openStateCodec).not.toHaveBeenCalled();

    const session = await subject.openStateCodecSession("ifReady");
    expect(session).not.toBeNull();
    await expect(session!.decode(new Uint8Array([1]))).resolves.toEqual({
      kind: "decoded",
      json: "{}",
    });
    expect(mockWorkerClient.openStateCodec).toHaveBeenCalledOnce();
    session!.close();
    session!.close();
    subject.dispose();
    expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledOnce();
  });

  it("waits for cold startup by default before returning a codec lease", async () => {
    let finishInitialization!: () => void;
    mockWorkerClient.initialize.mockReturnValueOnce(
      new Promise<void>((resolve) => { finishInitialization = resolve; }),
    );
    let settled = false;
    const opening = subject.openStateCodecSession().then((session) => {
      settled = true;
      return session;
    });
    await Promise.resolve();
    expect(settled).toBe(false);
    expect(mockWorkerClient.openStateCodec).not.toHaveBeenCalled();
    finishInitialization();
    const session = await opening;
    expect(session).not.toBeNull();
    await expect(session!.decode(new Uint8Array([1]))).resolves.toEqual({
      kind: "decoded",
      json: "{}",
    });
  });

  it.each(["resolve", "reject"] as const)(
    "does not revive a disposed facade or leak a lease when background startup later %ss",
    async (completion) => {
      let finishInitialization!: () => void;
      let failInitialization!: (error: Error) => void;
      mockWorkerClient.initialize.mockReturnValueOnce(
        new Promise<void>((resolve, reject) => {
          finishInitialization = resolve;
          failInitialization = reject;
        }),
      );
      let settled = false;
      const opening = subject.openStateCodecSession("ifReady").then((session) => {
        settled = true;
        return session;
      });
      // Observe the public request even if the prompt-return assertion fails;
      // background initialization itself must still consume its own rejection.
      void opening.catch(() => undefined);
      try {
        await vi.waitFor(() => expect(settled).toBe(true));
        await expect(opening).resolves.toBeNull();
      } finally {
        subject.dispose();
        if (completion === "resolve") finishInitialization();
        else failInitialization(new Error("startup canceled"));
      }
      await vi.waitFor(() => expect(mockWorkerClient.dispose).toHaveBeenCalledOnce());
      await expect(subject.openStateCodecSession("ifReady")).resolves.toBeNull();
      expect(mockWorkerClient.initialize).toHaveBeenCalledOnce();
      expect(mockWorkerClient.openStateCodec).not.toHaveBeenCalled();
      expect(ensureWasmInit).not.toHaveBeenCalled();
    },
  );

  it("binds a lease to its worker session and closes it exactly once", async () => {
    mockWorkerClient.openStateCodec.mockResolvedValueOnce(41);
    mockWorkerClient.decodeStateCodec.mockResolvedValueOnce({
      kind: "decoded",
      json: '{"type":"Pong"}',
    });
    await subject.initialize();

    const session = await subject.openStateCodecSession();
    expect(session).not.toBeNull();
    await expect(session!.decode(new Uint8Array([1, 2]))).resolves.toEqual({
      kind: "decoded",
      json: '{"type":"Pong"}',
    });
    expect(mockWorkerClient.decodeStateCodec).toHaveBeenCalledWith(41, expect.any(Uint8Array));

    session!.close();
    session!.close();
    expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledOnce();
    expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledWith(41);
    await expect(session!.decode(new Uint8Array([3]))).rejects
      .toBeInstanceOf(StateCodecLifecycleError);
  });

  // A worker decode in flight when the lease is released must not emit: the late
  // result is converted to a lifecycle rejection, the lease is released once,
  // and the rejection is observed by the caller (no unhandled rejection).
  async function pendingWorkerDecode() {
    mockWorkerClient.openStateCodec.mockResolvedValueOnce(41);
    let finishDecode!: (result: { kind: "decoded"; json: string }) => void;
    mockWorkerClient.decodeStateCodec.mockReturnValueOnce(
      new Promise((resolve) => { finishDecode = resolve; }),
    );
    await subject.initialize();
    const session = await subject.openStateCodecSession();
    expect(session).not.toBeNull();
    const outcome = session!.decode(new Uint8Array([1])).then(
      (value) => ({ resolvedWith: value }),
      (error: unknown) => error,
    );
    await vi.waitFor(() => expect(mockWorkerClient.decodeStateCodec).toHaveBeenCalledOnce());
    return { session: session!, finishDecode, outcome };
  }

  it("emits a worker decode that completes while the lease is still held", async () => {
    // Positive control: the same pending decode DOES emit when nothing released
    // the lease, so the rejection rows below are not a dead path.
    const { session, finishDecode, outcome } = await pendingWorkerDecode();
    finishDecode({ kind: "decoded", json: '{"type":"Pong"}' });
    await expect(outcome).resolves.toEqual({
      resolvedWith: { kind: "decoded", json: '{"type":"Pong"}' },
    });
    expect(mockWorkerClient.closeStateCodec).not.toHaveBeenCalled();
    session.close();
    expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledOnce();
  });

  it.each(["session close", "adapter dispose"] as const)(
    "rejects a worker decode that is pending when the %s releases the lease",
    async (how) => {
      const { session, finishDecode, outcome } = await pendingWorkerDecode();

      if (how === "session close") session.close();
      else subject.dispose();
      expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledOnce();
      expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledWith(41);

      finishDecode({ kind: "decoded", json: '{"type":"Pong"}' });
      const settled = await outcome;
      expect(settled).toBeInstanceOf(StateCodecLifecycleError);
      expect(settled).not.toHaveProperty("resolvedWith");
      // The release stays single even after the late result and a repeat close.
      session.close();
      expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledOnce();
    },
  );

  it("disposing fallback facade A preserves facade B's retained baseline", async () => {
    const sibling = new WasmAdapter();
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await subject.initialize();
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    await sibling.initialize();
    const aFree = vi.fn();
    const bFree = vi.fn();
    const bClone = { json: () => '{"viewer":"B"}', free: vi.fn() };
    stateCodecDecodeJs
      .mockReturnValueOnce({ json: () => '{"viewer":"A"}', free: aFree, clone_handle: vi.fn() })
      .mockReturnValueOnce({ json: () => '{"viewer":"B"}', free: bFree, clone_handle: () => bClone })
      .mockImplementationOnce((_frame, baseline) => {
        // B's second decode must receive B's retained clone, not A or null.
        expect(baseline).toBe(bClone);
        return { json: () => '{"viewer":"B","turn":2}', free: vi.fn(), clone_handle: vi.fn() };
      });
    try {
      const first = await subject.openStateCodecSession();
      const second = await sibling.openStateCodecSession();
      expect(await first!.decode(new Uint8Array([1]))).toEqual({ kind: "decoded", json: '{"viewer":"A"}' });
      expect(await second!.decode(new Uint8Array([2]))).toEqual({ kind: "decoded", json: '{"viewer":"B"}' });
      subject.dispose();
      expect(await second!.decode(new Uint8Array([3]))).toEqual({ kind: "decoded", json: '{"viewer":"B","turn":2}' });
      expect(aFree).toHaveBeenCalledOnce();
      expect(bFree).toHaveBeenCalledOnce();
      await expect(first!.decode(new Uint8Array([4]))).rejects.toBeInstanceOf(StateCodecLifecycleError);
    } finally {
      sibling.dispose();
    }
  });

  it("releases this facade's leases on dispose", async () => {
    mockWorkerClient.openStateCodec.mockResolvedValueOnce(1).mockResolvedValueOnce(2);
    await subject.initialize();
    await subject.openStateCodecSession();
    await subject.openStateCodecSession();

    subject.dispose();

    expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledTimes(2);
    expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledWith(1);
    expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledWith(2);
  });

  it("closes a session that opens after disposal won the race", async () => {
    let finishOpen!: (sessionId: number) => void;
    mockWorkerClient.openStateCodec.mockReturnValueOnce(
      new Promise<number>((resolve) => { finishOpen = resolve; }),
    );
    await subject.initialize();

    const opening = subject.openStateCodecSession();
    await vi.waitFor(() => expect(mockWorkerClient.openStateCodec).toHaveBeenCalledOnce());
    subject.dispose();
    finishOpen(7);

    await expect(opening).resolves.toBeNull();
    expect(mockWorkerClient.closeStateCodec).toHaveBeenCalledWith(7);
  });

  it.each(["wait", "ifReady"] as const)("opens and decodes through the ready main-thread fallback (%s)", async (startup) => {
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    const free = vi.fn();
    stateCodecDecodeJs.mockReturnValue({
      json: () => '{"type":"StateUpdate"}',
      free,
      clone_handle: vi.fn(),
    });
    await subject.initialize();
    expect(subject.getEngineClient()).toBeNull();

    const session = await subject.openStateCodecSession(startup);
    expect(session).not.toBeNull();
    await expect(session!.decode(new Uint8Array([1]))).resolves.toEqual({
      kind: "decoded",
      json: '{"type":"StateUpdate"}',
    });
    expect(stateCodecDecodeJs).toHaveBeenCalledOnce();
    session!.close();
    await expect(session!.decode(new Uint8Array([2]))).rejects
      .toBeInstanceOf(StateCodecLifecycleError);
  });

  // The main-thread fallback runtime is module-level and outlives every facade
  // (`mainThreadRuntimePromise`), and a decoder trap poisons it for the rest of
  // that module's life. Every test that drives a RuntimeError through it
  // therefore evaluates its own copy of the module, so no later test opens a
  // codec session against a poisoned runtime. There is deliberately no product
  // reset hook.
  async function isolatedFallbackModule() {
    vi.resetModules();
    const adapterModule = await import("../wasm-adapter");
    const runtimeModule = await import("../state-codec-runtime");
    return {
      WasmAdapter: adapterModule.WasmAdapter,
      StateCodecLifecycleError: runtimeModule.StateCodecLifecycleError,
    };
  }

  function sessionHandle(json: string, free: () => void = vi.fn()) {
    return {
      json: () => json,
      free,
      clone_handle: () => ({ json: () => "{}", free: vi.fn() }),
    };
  }

  it("classifies a wasm trap as a lifecycle failure and a codec rejection as resync on the main-thread fallback", async () => {
    const isolated = await isolatedFallbackModule();
    const fallback = new isolated.WasmAdapter();
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    const firstFree = vi.fn();
    const thirdFree = vi.fn();
    stateCodecDecodeJs
      .mockReturnValueOnce({
        json: () => '{"n":1}',
        free: firstFree,
        clone_handle: () => ({ json: () => "{}", free: vi.fn() }),
      })
      .mockImplementationOnce(() => {
        throw new Error("base hash mismatch");
      })
      .mockReturnValueOnce({
        json: () => '{"n":3}',
        free: thirdFree,
        clone_handle: () => ({ json: () => "{}", free: vi.fn() }),
      })
      .mockImplementationOnce(() => {
        throw new WebAssembly.RuntimeError("unreachable");
      });
    try {
      await fallback.initialize();
      const session = await fallback.openStateCodecSession();

      // Reach guard: the same session decodes normally and reports an ordinary
      // codec rejection as resyncRequired (dropping the baseline), so the trap
      // rejection below cannot be a session that never decoded.
      await expect(session!.decode(new Uint8Array([1]))).resolves.toEqual({
        kind: "decoded",
        json: '{"n":1}',
      });
      await expect(session!.decode(new Uint8Array([2]))).resolves.toEqual({ kind: "resyncRequired" });
      expect(firstFree).toHaveBeenCalledOnce();
      await expect(session!.decode(new Uint8Array([3]))).resolves.toEqual({
        kind: "decoded",
        json: '{"n":3}',
      });

      await expect(session!.decode(new Uint8Array([4]))).rejects
        .toBeInstanceOf(isolated.StateCodecLifecycleError);
      expect(thirdFree).toHaveBeenCalledOnce();
      session!.close();
    } finally {
      fallback.dispose();
    }
  });

  it("poisons the shared fallback runtime on a wasm trap: no new session, no decode on a sibling lease, and facade disposal does not clear it", async () => {
    const isolated = await isolatedFallbackModule();
    const fallback = new isolated.WasmAdapter();
    const successor = new isolated.WasmAdapter();
    mockWorkerClient.initialize.mockRejectedValue(new Error("worker unavailable"));
    stateCodecDecodeJs
      .mockReturnValueOnce(sessionHandle('{"sibling":1}'))
      .mockImplementationOnce(() => { throw new WebAssembly.RuntimeError("unreachable"); });
    try {
      await fallback.initialize();
      const trapped = await fallback.openStateCodecSession();
      const sibling = await fallback.openStateCodecSession();
      // Reach guard: before the trap both leases are live and the decoder runs.
      await expect(sibling!.decode(new Uint8Array([1]))).resolves
        .toEqual({ kind: "decoded", json: '{"sibling":1}' });

      await expect(trapped!.decode(new Uint8Array([2]))).rejects
        .toBeInstanceOf(isolated.StateCodecLifecycleError);
      const decoderCalls = stateCodecDecodeJs.mock.calls.length;
      expect(decoderCalls).toBe(2);

      // The sibling lease opened before the trap never re-enters the decoder.
      await expect(sibling!.decode(new Uint8Array([3]))).rejects
        .toBeInstanceOf(isolated.StateCodecLifecycleError);
      // A new session on the same runtime is refused before allocation.
      await expect(fallback.openStateCodecSession()).rejects
        .toBeInstanceOf(isolated.StateCodecLifecycleError);

      // Closing the leases and disposing the facade do not clear the poison:
      // a successor facade shares the module-level runtime.
      trapped!.close();
      sibling!.close();
      fallback.dispose();
      await successor.initialize();
      await expect(successor.openStateCodecSession()).rejects
        .toBeInstanceOf(isolated.StateCodecLifecycleError);
      expect(stateCodecDecodeJs).toHaveBeenCalledTimes(decoderCalls);
    } finally {
      mockWorkerClient.initialize.mockResolvedValue(undefined);
      fallback.dispose();
      successor.dispose();
    }
  });

  it("opens and decodes healthily on a genuinely new fallback runtime after another runtime trapped", async () => {
    const trappedModule = await isolatedFallbackModule();
    const trapped = new trappedModule.WasmAdapter();
    mockWorkerClient.initialize.mockRejectedValue(new Error("worker unavailable"));
    stateCodecDecodeJs.mockImplementationOnce(() => { throw new WebAssembly.RuntimeError("unreachable"); });
    let healthyModule: Awaited<ReturnType<typeof isolatedFallbackModule>> | null = null;
    let healthy: InstanceType<typeof trappedModule.WasmAdapter> | null = null;
    try {
      await trapped.initialize();
      const lease = await trapped.openStateCodecSession();
      await expect(lease!.decode(new Uint8Array([1]))).rejects
        .toBeInstanceOf(trappedModule.StateCodecLifecycleError);
      await expect(trapped.openStateCodecSession()).rejects
        .toBeInstanceOf(trappedModule.StateCodecLifecycleError);

      // A re-evaluated module is a new runtime (as a reloaded page or a
      // replacement worker would be): a positive decode proves it is healthy.
      healthyModule = await isolatedFallbackModule();
      healthy = new healthyModule.WasmAdapter();
      stateCodecDecodeJs.mockReturnValueOnce(sessionHandle('{"healthy":true}'));
      await healthy.initialize();
      const session = await healthy.openStateCodecSession();
      expect(session).not.toBeNull();
      await expect(session!.decode(new Uint8Array([2]))).resolves
        .toEqual({ kind: "decoded", json: '{"healthy":true}' });
    } finally {
      mockWorkerClient.initialize.mockResolvedValue(undefined);
      trapped.dispose();
      healthy?.dispose();
    }
  });

  it.each([
    ["a baseline clone", "clone"],
    ["reading the decoded text", "json"],
  ] as const)("poisons the runtime when %s traps, but not when it fails for another reason", async (_label, where) => {
    const failure = (trap: boolean) => (trap ? new WebAssembly.RuntimeError("unreachable") : new Error("unreadable"));
    const build = (trap: boolean) => {
      const handle = (json: string) => ({
        json: () => {
          if (where === "json" && json === "second") throw failure(trap);
          return json;
        },
        free: vi.fn(),
        clone_handle: () => {
          if (where === "clone") throw failure(trap);
          return { json: () => "{}", free: vi.fn() };
        },
      });
      let calls = 0;
      const engine = { state_codec_decode: vi.fn(() => handle(++calls === 1 ? "first" : "second")) };
      return new StateCodecRuntime(engine as unknown as EngineModule);
    };
    const drive = (runtime: StateCodecRuntime) => {
      const session = runtime.open();
      // Reach guard: the first decode succeeds and retains a baseline.
      expect(runtime.decode(session, new Uint8Array([1]))).toEqual({ kind: "decoded", json: "first" });
      expect(() => runtime.decode(session, new Uint8Array([2]))).toThrow(StateCodecLifecycleError);
    };

    const trapped = build(true);
    drive(trapped);
    expect(trapped.state).toEqual({ kind: "poisoned", reason: "wasmTrap" });
    expect(() => trapped.open()).toThrow(StateCodecLifecycleError);

    const ordinary = build(false);
    drive(ordinary);
    expect(ordinary.state).toEqual({ kind: "ready" });
    expect(() => ordinary.open()).not.toThrow();
  });

  it("does not poison the fallback runtime on an integrity rejection or a decode timeout", async () => {
    const isolated = await isolatedFallbackModule();
    const fallback = new isolated.WasmAdapter();
    mockWorkerClient.initialize.mockRejectedValue(new Error("worker unavailable"));
    stateCodecDecodeJs
      .mockImplementationOnce(() => { throw new Error("result hash mismatch"); })
      .mockReturnValue(sessionHandle('{"alive":true}'));
    try {
      await fallback.initialize();
      const session = await fallback.openStateCodecSession();
      await expect(session!.decode(new Uint8Array([1]))).resolves.toEqual({ kind: "resyncRequired" });
      // Reach guard: the rejection is followed by a healthy decode, and a new
      // session still opens on the same runtime.
      await expect(session!.decode(new Uint8Array([2]))).resolves
        .toEqual({ kind: "decoded", json: '{"alive":true}' });

      // A decode that merely exceeds the caller deadline executes no trap.
      let releaseQueue!: (state: unknown) => void;
      getGameStateJs.mockReturnValueOnce(new Promise((resolve) => { releaseQueue = resolve; }));
      void fallback.getState();
      vi.useFakeTimers();
      const timedOut = session!.decode(new Uint8Array([3])).then(
        () => "resolved",
        (error: unknown) => error,
      );
      await vi.advanceTimersByTimeAsync(STATE_CODEC_DECODE_TIMEOUT_MS + 1);
      await expect(timedOut).resolves.toMatchObject({ message: expect.stringMatching(/timed out/) });
      releaseQueue(buildGameState());
      await vi.advanceTimersByTimeAsync(0);
      vi.useRealTimers();

      const next = await fallback.openStateCodecSession();
      expect(next).not.toBeNull();
      await expect(next!.decode(new Uint8Array([4]))).resolves
        .toEqual({ kind: "decoded", json: '{"alive":true}' });
    } finally {
      vi.useRealTimers();
      mockWorkerClient.initialize.mockResolvedValue(undefined);
      fallback.dispose();
    }
  });

  it("applies the caller-visible decode deadline on the main-thread fallback", async () => {
    mockWorkerClient.initialize.mockRejectedValueOnce(new Error("worker unavailable"));
    stateCodecDecodeJs.mockReturnValue({ json: () => "{}", free: vi.fn(), clone_handle: vi.fn() });
    await subject.initialize();
    const session = await subject.openStateCodecSession();

    // Block the shared runtime queue behind one never-settling engine read.
    let releaseQueue!: (state: unknown) => void;
    getGameStateJs.mockReturnValueOnce(new Promise((resolve) => { releaseQueue = resolve; }));
    void subject.getState();

    vi.useFakeTimers();
    // Observe before the timer fires: the rejection lands inside the advance.
    const outcome = session!.decode(new Uint8Array([1])).then(
      () => "resolved",
      (error: unknown) => error,
    );
    await vi.advanceTimersByTimeAsync(STATE_CODEC_DECODE_TIMEOUT_MS + 1);
    await expect(outcome).resolves.toMatchObject({ message: expect.stringMatching(/timed out/) });
    session!.close();

    releaseQueue(buildGameState());
    await vi.advanceTimersByTimeAsync(0);
  });
});

// ── Decode-frame transfer across the real worker boundary ───────────────
//
// The rest of this file mocks `EngineWorkerClient`, so this row loads the real
// module (bypassing the mock) to prove the transfer list itself.

describe("EngineWorkerClient codec frame transfer", () => {
  class TransferWorker {
    static last: TransferWorker | null = null;
    onmessage: ((event: MessageEvent) => void) | null = null;
    onerror: ((event: ErrorEvent) => void) | null = null;
    readonly ids: number[] = [];

    constructor() {
      TransferWorker.last = this;
    }

    postMessage(message: Record<string, unknown>, transfer?: Transferable[]): void {
      // A real transfer detaches the source buffer; structuredClone emulates it.
      structuredClone(message, { transfer });
      this.ids.push(message.id as number);
      const id = message.id as number;
      const result = { kind: "decoded", json: '{"type":"Pong"}' };
      queueMicrotask(() => {
        this.onmessage?.({ data: { type: "result", id, data: result } } as MessageEvent);
      });
    }

    terminate(): void {}
  }

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("transfers the whole frame buffer so the caller's view is detached", async () => {
    vi.stubGlobal("Worker", TransferWorker);
    const actual = await vi.importActual<typeof import("../engine-worker-client")>(
      "../engine-worker-client",
    );
    const client = new actual.EngineWorkerClient();
    try {
      const frame = new TextEncoder().encode(JSON.stringify({ type: "Full", data: {} }));
      const pending = client.decodeStateCodec(3, frame);

      expect(TransferWorker.last!.ids).toHaveLength(1);
      // Ownership moved: the caller can no longer read through its view.
      expect(frame.byteLength).toBe(0);
      await expect(pending).resolves.toEqual({ kind: "decoded", json: '{"type":"Pong"}' });
    } finally {
      client.dispose();
    }
  });

  it("rejects decode at 60s, ignores its late reply, and still accepts a subsequent request", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("Worker", StubWorker);
    const actual = await vi.importActual<typeof import("../engine-worker-client")>("../engine-worker-client");
    const client = new actual.EngineWorkerClient();
    try {
      const outcome = client.decodeStateCodec(3, new TextEncoder().encode("frame")).catch((error: unknown) => error);
      const worker = StubWorker.last!;
      const firstId = worker.posted[0].id as number;
      await vi.advanceTimersByTimeAsync(60_000);
      expect(await outcome).toMatchObject({ message: expect.stringContaining("timed out") });
      worker.replyResult(firstId, { kind: "decoded", json: "late" });
      const next = client.decodeStateCodec(4, new TextEncoder().encode("next"));
      worker.replyResult(worker.posted[1].id as number, { kind: "decoded", json: "live" });
      await expect(next).resolves.toEqual({ kind: "decoded", json: "live" });
    } finally {
      client.dispose();
      vi.useRealTimers();
    }
  });

  it("rejects synchronous post failure without a lingering timeout or poisoned requests", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("Worker", StubWorker);
    const actual = await vi.importActual<typeof import("../engine-worker-client")>("../engine-worker-client");
    const client = new actual.EngineWorkerClient();
    try {
      const worker = StubWorker.last!;
      const post = vi.spyOn(worker, "postMessage").mockImplementationOnce(() => { throw new Error("post failed"); });
      await expect(client.decodeStateCodec(1, new Uint8Array([1]))).rejects.toThrow("post failed");
      expect(vi.getTimerCount()).toBe(0);
      post.mockRestore();
      const next = client.openStateCodec();
      await vi.advanceTimersByTimeAsync(60_001);
      worker.replyResult(worker.posted[0].id as number, 5);
      await expect(next).resolves.toBe(5); // Open responses are never orphaned by a watchdog.
    } finally {
      client.dispose();
      vi.useRealTimers();
    }
  });
});
