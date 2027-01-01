import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import germanGame from "../../i18n/locales/de/game.json";
import { StrictMode } from "react";
import { FifoWebLocks } from "../../test/helpers/fifoWebLocks";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { WasmAdapter } from "../../adapter/wasm-adapter";
import { EngineWorkerClient } from "../../adapter/engine-worker-client";
import { audioManager } from "../../audio/AudioManager";
import { ACTIVE_DECK_KEY, GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX, STORAGE_KEY_PREFIX } from "../../constants/storage";
import { AdapterErrorCode, type ActionRejection, type GameAction, type LocalGamePosition, type LocalResumeExecution, type LocalResumeWireResult,
  type PhaseStop, type RestoredStackAutomationPresentation } from "../../adapter/types";
import { dispatchAction, isDispatchIdle } from "../../game/dispatch";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { claimEngine, currentEngineClaim } from "../../stores/engineRecoveryGate";
import { useGameStore } from "../../stores/gameStore";
import { FORMAT_DEFAULTS, useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { markPendingAutoUpdate } from "../../pwa/updateMarker";
import { mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState, buildLegalActionsResult, buildManaPaymentWaitingFor } from "../../test/factories/gameStateFactory";
import { GameProvider } from "../GameProvider";

const io = vi.hoisted(() => ({
  records: new Map<string, unknown>(),
  get: vi.fn(),
  set: vi.fn(),
  setMany: vi.fn(),
  del: vi.fn(),
  delMany: vi.fn(),
  shared: vi.fn(),
  draftLifecycle: vi.fn(),
  draftRun: vi.fn(),
  controllerStart: vi.fn(),
  controllerDispose: vi.fn(),
  nativeEnabled: false,
}));

vi.mock("idb-keyval", () => ({
  createStore: () => ({}),
  get: io.get,
  set: io.set,
  setMany: io.setMany,
  del: io.del,
  delMany: io.delMany,
}));

vi.mock("../../adapter/wasm-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/wasm-adapter")>(),
  getSharedAdapter: io.shared,
}));

vi.mock("../../services/quickDraftPersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/quickDraftPersistence")>(),
  inspectActiveQuickDraftLifecycle: io.draftLifecycle,
  loadDraftRun: io.draftRun,
}));

vi.mock("../../services/nativeEngine", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/nativeEngine")>(),
  canAttemptNativeEngine: () => io.nativeEnabled,
  nativeEngineKeyForCurrentOrigin: () => io.nativeEnabled ? { release: { version: "test" } } : null,
}));

vi.mock("../../game/controllers/gameLoopController", () => ({
  createGameLoopController: () => ({ start: io.controllerStart, dispose: io.controllerDispose }),
}));

vi.mock("../../audio/AudioManager", () => ({ audioManager: { setContext: vi.fn() } }));
vi.mock("../../hooks/useGameplayPreferencesSync", () => ({ useGameplayPreferencesSync: () => {} }));

const resumePresentation: RestoredStackAutomationPresentation = {
  outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [],
};

function connectSharedBackend(engine: object) {
  const adapter = new WasmAdapter();
  Object.assign(adapter, {
    initialized: true,
    cardDbLoaded: true,
    engine,
  });
  io.shared.mockReturnValue(adapter);
  return adapter;
}

function installBackend(backend: { resumeLocalGame: ReturnType<typeof vi.fn> }) {
  const resetGame = vi.fn().mockResolvedValue(undefined);
  const adapter = connectSharedBackend({ ...backend, resetGame, dispose: vi.fn() });
  return { adapter, resetGame };
}

interface WorkerCommand {
  type: string;
  id: number;
  expectedInstallation?: string;
}

class ResumeWorker {
  onmessage?: (event: MessageEvent) => void;
  onerror?: (event: ErrorEvent) => void;
  sent: WorkerCommand[] = [];
  live: LocalGamePosition | "multiplayer" | null = null;
  failPost = false;
  holdReset = false;
  terminate = vi.fn();

  postMessage = vi.fn((command: WorkerCommand) => {
    if (command.type === "resumeLocalGame" && this.failPost) throw new Error("Could not post resume");
    this.sent.push(command);
    if (command.type === "resetGame" && !this.holdReset) this.finishReset(command);
  });

  commands(type: string) {
    return this.sent.filter((command) => command.type === type);
  }

  result(command: WorkerCommand, data: unknown) {
    this.onmessage?.(new MessageEvent("message", { data: { type: "result", id: command.id, data } }));
  }

  occupy(command: WorkerCommand, message: string) {
    this.onmessage?.(new MessageEvent("message", {
      data: { type: "error", id: command.id, engineOccupied: true, message },
    }));
  }

  refuseRestore(command: WorkerCommand, message: string, incompatible: boolean) {
    this.onmessage?.(new MessageEvent("message", {
      data: { type: "error", id: command.id, message, ...(incompatible && { restoreIncompatible: true }) },
    }));
  }

  refuseContinuation(command: WorkerCommand, message: string) {
    this.onmessage?.(new MessageEvent("message", {
      data: { type: "error", id: command.id, message, restoreRefused: true },
    }));
  }

  rejectStaleAction(command: WorkerCommand) {
    const rejection: ActionRejection = {
      code: "stale_action",
      disposition: "stale",
      message: "The payment prompt has advanced",
      related_object_ids: [],
    };
    this.onmessage?.(new MessageEvent("message", { data: {
      type: "error", id: command.id, message: rejection.message, actionRejection: rejection,
    } }));
  }

  install(command: WorkerCommand, reply: LocalResumeWireResult) {
    this.live = reply.snapshot.localPosition ?? null;
    this.result(command, reply);
  }

  finishReset(command: WorkerCommand) {
    const expected = command.expectedInstallation;
    const clears = expected === undefined || (this.live !== "multiplayer" && this.live?.installation === expected);
    if (clears) this.live = null;
    this.result(command, expected === undefined ? null : clears);
    return clears;
  }
}

function installWorkerBackend() {
  const worker = new ResumeWorker();
  vi.stubGlobal("Worker", function () { return worker; });
  const adapter = connectSharedBackend(new EngineWorkerClient());
  const admitted = vi.fn();
  const settled = vi.fn<(execution: LocalResumeExecution) => void>();
  const resume = adapter.resumeLocalGame.bind(adapter);
  const invocation = vi.spyOn(adapter, "resumeLocalGame").mockImplementation((saved, points, admit, recovery, preferences, observer) =>
    resume(saved, points, admit, recovery, preferences, observer && {
      admitted: () => { observer.admitted(); admitted(); },
      settled: (execution) => { observer.settled(execution); settled(execution); },
    }));
  return { adapter, worker, admitted, settled, invocation };
}

function seedSavedGame(gameId: string) {
  const savedKey = GAME_KEY_PREFIX + gameId;
  const checkpointsKey = GAME_CHECKPOINTS_PREFIX + gameId;
  const saved = { state: buildGameState({ turn_number: 4 }) };
  const checkpoints = [{ state: buildGameState({ turn_number: 3 }) }];
  io.records.set(savedKey, saved);
  io.records.set(checkpointsKey, checkpoints);
  return { savedKey, checkpointsKey, saved, checkpoints };
}

function installLaunchableLocalDeck(): void {
  const name = "Local Resume Proof Deck";
  localStorage.setItem(`${STORAGE_KEY_PREFIX}${name}`, JSON.stringify({
    main: [{ name: "Mountain", count: 60 }],
    sideboard: [],
    format: "Standard",
  }));
  localStorage.setItem(ACTIVE_DECK_KEY, name);
}

function projectForeignGame(adapter: WasmAdapter) {
  const gameState = buildGameState({ turn_number: 29 });
  const projection = { adapter, gameId: "foreign-game", gameState, gameSessionGeneration: 304,
    turnCheckpoints: [{ state: gameState, scope: "foreign-game-scope" }] };
  useGameStore.setState(projection);
  return projection;
}

function projectPromptOverlay() {
  const action: GameAction = { type: "CancelCast" };
  const prompt = {
    waitingFor: buildManaPaymentWaitingFor(),
    legalActions: [action],
    restoredStackAutomation: { ...resumePresentation, outcome: "progressed", automatedResolutionCount: 1 },
  } satisfies Partial<ReturnType<typeof useGameStore.getState>>;
  const pendingAbilityChoice = {
    objectId: 7,
    actions: [{ type: "ActivateAbility", data: { source_id: 7, ability_index: 1 } }],
  } satisfies NonNullable<ReturnType<typeof useUiStore.getState>["pendingAbilityChoice"]>;
  useGameStore.setState(prompt);
  useUiStore.getState().setPendingAbilityChoice(pendingAbilityChoice);
  return { action, prompt, pendingAbilityChoice };
}

function nextTimerTurn() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

function outcome(turnNumber: number, save: "valid" | "empty" | "rejected", eligible: number[] = []): LocalResumeWireResult {
  const state = buildGameState({ turn_number: turnNumber });
  const localPosition = mockLocalPosition(state);
  return {
    snapshot: { state, localPosition, legalResult: buildLegalActionsResult() },
    presentation: resumePresentation,
    eligible,
    persistence: save === "rejected"
      ? { kind: "failed", message: "engine export rejected" }
      : {
          kind: "captured",
          captured: {
            kind: "captured", context: localPosition,
            json: save === "empty" ? "" : JSON.stringify({ state, precast_shortcut_runtime: null }),
          },
        },
  };
}

describe("local GameProvider resume with usable installed state", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    sessionStorage.clear();
    io.records.clear();
    io.get.mockReset().mockImplementation(async (key: string) => io.records.get(key));
    io.set.mockReset().mockImplementation(async (key: string, value: unknown) => { io.records.set(key, value); });
    io.setMany.mockReset().mockImplementation(async (entries: [string, unknown][]) => {
      for (const [key, value] of entries) io.records.set(key, value);
    });
    io.delMany.mockReset().mockImplementation(async (keys: string[]) => {
      for (const key of keys) io.records.delete(key);
    });
    useGameStore.getState().reset();
    useAppNotificationStore.getState().clearNotification();
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
  });

  afterEach(() => {
    cleanup();
    io.nativeEnabled = false;
    useMultiplayerStore.getState().setStateWithheld(null);
    useUiStore.getState().setPendingAbilityChoice(null);
    vi.unstubAllGlobals();
  });

  it.each([
    { branch: "ordinary", failure: "rejected" },
    { branch: "ordinary", failure: "empty" },
    { branch: "ordinary", failure: "write" },
    { branch: "draft", failure: "write" },
  ] as const)("continues the $branch game after $failure persistence", async ({ branch, failure }) => {
    const gameId = "retained-game";
    const saved = { state: buildGameState({ turn_number: 4 }), precast_shortcut_runtime: null };
    const savedKey = GAME_KEY_PREFIX + gameId;
    const checkpointsKey = GAME_CHECKPOINTS_PREFIX + gameId;
    const legacy = [{ state: buildGameState({ turn_number: 3 }) }];
    io.records.set(savedKey, saved);
    if (branch === "draft") io.records.set(checkpointsKey, legacy);
    const backend = { resumeLocalGame: vi.fn().mockResolvedValue(outcome(5, failure === "write" ? "valid" : failure)) };
    if (failure === "write") io[branch === "draft" ? "setMany" : "set"].mockRejectedValueOnce(new Error("quota exceeded"));
    const { adapter } = installBackend(backend);
    const requirements = adapter as unknown as { requireCardDb(): Promise<void> };
    let releaseCardDb!: () => void;
    const prepare = vi.spyOn(requirements, "requireCardDb").mockImplementationOnce(() =>
      new Promise<void>((resolve) => { releaseCardDb = resolve; }));
    const init = vi.spyOn(adapter, "initializeGame");
    const onNoDeck = vi.fn();

    if (branch === "draft") {
      io.draftLifecycle.mockResolvedValue({ id: "draft", setCode: "TST", phase: "playing", currentGameId: gameId });
      const opponentDeck = ["Swamp"];
      io.draftRun.mockResolvedValue({
        format: "run", results: [], playerDeck: ["Island"], opponentDeck, usedBotSeats: [1],
        activeMatch: { draftId: "draft", gameId, format: "run", resultCountAtLaunch: 0, botSeat: 1, opponentDeck },
      });
      sessionStorage.setItem("phase:draft-deck:" + gameId, "{}");
    }

    render(<GameProvider gameId={gameId} mode="ai" source={branch === "draft" ? "draft" : undefined}
      draftId={branch === "draft" ? "draft" : undefined} onNoDeck={onNoDeck}><div /></GameProvider>);

    await waitFor(() => expect(prepare).toHaveBeenCalledOnce());
    expect(useGameStore.getState().gameState).toBeNull();
    expect(backend.resumeLocalGame).not.toHaveBeenCalled();
    const phaseStops: PhaseStop[] = [{ phase: "End", scope: "OpponentsTurns" }];
    await act(async () => {
      usePreferencesStore.setState({ priorityPassingMode: branch === "ordinary" ? "FullControl" : "SkipLowUseWindows", phaseStops });
      releaseCardDb();
    });
    await waitFor(() => expect(io.controllerStart).toHaveBeenCalledOnce());
    expect(audioManager.setContext).toHaveBeenCalledWith("battlefield");
    expect(backend.resumeLocalGame).toHaveBeenCalledExactlyOnceWith(
      JSON.stringify(saved), branch === "draft" ? legacy.map((point) => JSON.stringify(point)) : [], 0, undefined,
      { priorityPassingMode: branch === "ordinary" ? "FullControl" : "SkipLowUseWindows", phaseStops },
      expect.any(Function),
    );
    expect(useGameStore.getState().gameState?.turn_number).toBe(5);
    expect(useAppNotificationStore.getState().notification?.title).toMatch(/\S/);
    expect(useAppNotificationStore.getState().expiresAt).toBeGreaterThan(Date.now());
    expect(io.records.get(savedKey)).toEqual(saved);
    expect(io.records.get(checkpointsKey)).toEqual(branch === "draft" ? legacy : undefined);
    expect(io.del).not.toHaveBeenCalled();
    expect(init).not.toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
    if (branch === "draft") expect(sessionStorage.getItem("phase:draft-deck:" + gameId)).toBeNull();
  });

  it.each([false, true])("retires a provider with no published adapter (successor: %s)", async (successor) => {
    const gameId = "before-physical-post";
    const savedKey = GAME_KEY_PREFIX + gameId;
    const existing = { state: buildGameState({ turn_number: 4 }) };
    io.records.set(savedKey, existing);
    const backend = { resumeLocalGame: vi.fn().mockResolvedValue(outcome(6, "valid")) };
    const { adapter, resetGame } = installBackend(backend);
    const requirements = adapter as unknown as { requireCardDb(): Promise<void> };
    const requireCardDb = requirements.requireCardDb.bind(adapter);
    let releaseOld!: () => void;
    const oldPreparation = vi.fn(() => new Promise<void>((resolve) => { releaseOld = resolve; }));
    const prepare = vi.spyOn(requirements, "requireCardDb").mockImplementationOnce(async () => {
      await requireCardDb();
      await oldPreparation();
    });
    const first = render(<GameProvider gameId={gameId} mode="local"><div /></GameProvider>);
    await waitFor(() => expect(oldPreparation).toHaveBeenCalledOnce());
    expect(useGameStore.getState().adapter).toBeNull();
    expect(backend.resumeLocalGame).not.toHaveBeenCalled();
    const startupClaim = currentEngineClaim();
    const { gameSessionGeneration } = useGameStore.getState();
    first.unmount();
    expect(currentEngineClaim()).toBe(startupClaim);
    expect(resetGame).not.toHaveBeenCalled();
    await nextTimerTurn();
    expect(useGameStore.getState().adapter).toBeNull();
    expect(useGameStore.getState().gameSessionGeneration).toBe(gameSessionGeneration);
    expect(currentEngineClaim()).toBe(startupClaim);

    if (successor) {
      render(<GameProvider gameId={gameId} mode="local" difficulty="Hard"><div /></GameProvider>);
      await waitFor(() => expect(io.controllerStart).toHaveBeenCalledOnce());
      expect(backend.resumeLocalGame).toHaveBeenCalledOnce();
    }
    releaseOld();
    await oldPreparation.mock.results[0]?.value;
    await nextTimerTurn();

    expect(prepare).toHaveBeenCalledTimes(successor ? 2 : 1);
    expect(backend.resumeLocalGame).toHaveBeenCalledTimes(successor ? 1 : 0);
    expect(io.controllerStart).toHaveBeenCalledTimes(successor ? 1 : 0);
    expect(useGameStore.getState().adapter).toBe(successor ? adapter : null);
    if (!successor) expect(useGameStore.getState().gameSessionGeneration).toBe(gameSessionGeneration);
    expect(io.records.get(savedKey)).toMatchObject({ state: { turn_number: successor ? 6 : 4 } });
    expect(currentEngineClaim()).toBe(startupClaim + (successor ? 1 : 0));
    expect(resetGame).not.toHaveBeenCalled();
  });

  it("leaves the save and history intact when both ring reads fail", async () => {
    const gameId = "unreadable-ring";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    const backend = { resumeLocalGame: vi.fn().mockResolvedValue(outcome(6, "valid")) };
    installBackend(backend);
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    io.get.mockImplementation(async (key: string) => {
      if (key === checkpointsKey) throw new Error("history unavailable");
      return io.records.get(key);
    });
    const locale = createInstance();
    await locale.init({ lng: "de", resources: { de: { game: germanGame } } });
    render(<I18nextProvider i18n={locale}>
      <GameProvider gameId={gameId} mode="local" onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>
    </I18nextProvider>);
    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith(
      "Der gespeicherte Zugverlauf konnte nicht gelesen werden. Öffne das Spiel erneut.",
    ));
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(io.get.mock.calls.filter(([key]) => key === checkpointsKey)).toHaveLength(2);
    expect(backend.resumeLocalGame).not.toHaveBeenCalled();
    expect(io.del).not.toHaveBeenCalled();
    expect(io.records.get(savedKey)).toEqual(saved);
    expect(io.records.get(checkpointsKey)).toEqual(checkpoints);
  });

  it("does not clean up the engine after a synchronous resume post failure", async () => {
    const gameId = "resume-post-failure";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    const { adapter, worker, admitted, settled, invocation } = installWorkerBackend();
    const projection = projectForeignGame(adapter);
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    worker.failPost = true;
    worker.live = "multiplayer";
    const app = render(<GameProvider gameId={gameId} mode="local" onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>);

    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith(
      "The saved game could not be restored.",
    ));
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(io.records.get(savedKey)).toEqual(saved);
    expect(io.records.get(checkpointsKey)).toEqual(checkpoints);
    expect(worker.postMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ type: "resumeLocalGame" }));
    expect(worker.commands("resumeLocalGame")).toHaveLength(0);
    expect(admitted).not.toHaveBeenCalled();
    expect(settled).toHaveBeenCalledExactlyOnceWith({ kind: "unposted" });
    await expect(invocation.mock.results[0]?.value).rejects.toThrow("Could not post resume");
    const claim = currentEngineClaim();
    app.unmount();
    expect(currentEngineClaim()).toBe(claim);
    await nextTimerTurn();
    expect(currentEngineClaim()).toBe(claim);
    expect(worker.commands("resetGame")).toHaveLength(0);
    expect(worker.live).toBe("multiplayer");
    expect(useGameStore.getState()).toMatchObject(projection);
    expect(io.controllerStart).not.toHaveBeenCalled();
  });

  it.each([
    { late: false, route: "local" },
    { late: true, route: "local" },
    { late: false, route: "native fallback" },
    { late: true, route: "native fallback" },
  ])("preserves the live host after an occupied reply (route: $route, reply after unmount: $late)", async ({ late, route }) => {
    const gameId = "occupied-engine";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    const { adapter, worker, admitted, settled, invocation } = installWorkerBackend();
    const projection = projectForeignGame(adapter);
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    const refusal = "restore_game_state refused: undo is disabled in multiplayer sessions";
    io.nativeEnabled = route === "native fallback";
    worker.live = "multiplayer";
    const app = render(<GameProvider gameId={gameId} mode={io.nativeEnabled ? "ai" : "local"} onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>);

    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    expect(worker.commands("resumeLocalGame")).toHaveLength(1);
    const [post] = worker.commands("resumeLocalGame");
    expect(post).toMatchObject({ stateJson: JSON.stringify(saved), checkpoints: checkpoints.map((point) => JSON.stringify(point)) });
    useGameStore.getState().setGameMode("p2p-host");
    const { action, prompt, pendingAbilityChoice } = projectPromptOverlay();
    const withheld = { revision: 41, reason: "Host state was withheld" };
    useMultiplayerStore.getState().setStateWithheld(withheld);
    const dispatched = dispatchAction(action, 0);
    const [actionPost] = worker.commands("submitAction");
    expect(actionPost).toMatchObject({ action, actor: 0 });
    expect(isDispatchIdle()).toBe(false);
    const claim = currentEngineClaim();
    try {
      if (late) {
        app.unmount();
        expect(currentEngineClaim()).toBe(claim);
        expect(settled).not.toHaveBeenCalled();
      }
      await act(async () => { worker.occupy(post, refusal); });
      expect(settled).toHaveBeenCalledExactlyOnceWith({ kind: "occupied" });
      if (late) {
        await expect(invocation.mock.results[0]?.value).resolves.toEqual({ kind: "superseded" });
        expect(onResumeFailed).not.toHaveBeenCalled();
        expect(onNoDeck).not.toHaveBeenCalled();
      } else {
        await expect(invocation.mock.results[0]?.value).rejects.toMatchObject({ code: AdapterErrorCode.ENGINE_OCCUPIED, message: refusal });
        expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith(`Could not restore saved game: ${refusal}`);
        expect(onNoDeck).not.toHaveBeenCalled();
        app.unmount();
        expect(currentEngineClaim()).toBe(claim);
      }
      await nextTimerTurn();
      expect(currentEngineClaim()).toBe(claim);
      expect(worker.sent).toEqual([post, actionPost]);
      expect(worker.live).toBe("multiplayer");
      expect(useGameStore.getState()).toMatchObject(projection);
      expect.soft(useGameStore.getState()).toMatchObject(prompt);
      expect.soft(useUiStore.getState().pendingAbilityChoice).toBe(pendingAbilityChoice);
      expect.soft(useMultiplayerStore.getState().stateWithheld).toBe(withheld);
      expect.soft(isDispatchIdle()).toBe(false);
      expect(io.records.get(savedKey)).toBe(saved);
      expect(io.records.get(checkpointsKey)).toBe(checkpoints);
      expect(io.del).not.toHaveBeenCalled();
      expect(io.controllerStart).not.toHaveBeenCalled();
    } finally {
      await act(async () => { worker.rejectStaleAction(actionPost); await dispatched; });
    }
    expect(isDispatchIdle()).toBe(true);
  });

  it.each(["local", "native fallback"])("reports a continuation refusal after restore without replacing or starting a launchable game (route: %s)", async (route) => {
    const gameId = "continuation-refusal";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    installLaunchableLocalDeck();
    vi.stubGlobal("fetch", vi.fn(async () => ({ ok: false, status: 404 })));
    const { adapter, worker, admitted, settled, invocation } = installWorkerBackend();
    vi.spyOn(adapter, "checkDeckCompatibility").mockResolvedValue({ selected_format_compatible: true });
    vi.spyOn(adapter, "getCardFaceData").mockRejectedValue(new Error("card data unavailable"));
    vi.spyOn(adapter, "checkDeckPrintingsBounds").mockRejectedValue(new Error("printing bounds unavailable"));
    const init = vi.spyOn(adapter, "initializeGame");
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    const refusal = "Player-resource change is not representable for player PlayerId(0)";
    io.nativeEnabled = route === "native fallback";
    markPendingAutoUpdate();
    render(<GameProvider
      gameId={gameId}
      mode={io.nativeEnabled ? "ai" : "local"}
      formatConfig={FORMAT_DEFAULTS.Standard}
      onNoDeck={onNoDeck}
      onResumeFailed={onResumeFailed}
    ><div /></GameProvider>);

    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    const [post] = worker.commands("resumeLocalGame");
    expect(post).toMatchObject({
      stateJson: JSON.stringify(saved),
      checkpoints: checkpoints.map((point) => JSON.stringify(point)),
    });
    await act(async () => { worker.refuseContinuation(post, refusal); });
    await expect(invocation.mock.results[0]?.value).rejects.toMatchObject({ message: refusal });
    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith(
      `Could not restore saved game: ${refusal}`,
    ));
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(settled).toHaveBeenCalledExactlyOnceWith({ kind: "unknown" });
    await nextTimerTurn();
    expect(useGameStore.getState()).toMatchObject({
      gameId: null,
      gameState: null,
      adapter: null,
      waitingFor: null,
      stateHistory: [],
      turnCheckpoints: [],
      localPosition: undefined,
    });
    expect(io.records.get(savedKey)).toBe(saved);
    expect(io.records.get(checkpointsKey)).toBe(checkpoints);
    expect(io.set).not.toHaveBeenCalled();
    expect(io.setMany).not.toHaveBeenCalled();
    expect(io.del).not.toHaveBeenCalled();
    expect(io.delMany).not.toHaveBeenCalled();
    expect(init).not.toHaveBeenCalled();
    expect(io.controllerStart).not.toHaveBeenCalled();
  });

  it.each(["local", "native fallback"])("calls neither callback when the resume fails after unmount (route: %s)", async (route) => {
    const gameId = "late-continuation-refusal";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    installLaunchableLocalDeck();
    vi.stubGlobal("fetch", vi.fn(async () => ({ ok: false, status: 404 })));
    const { adapter, worker, admitted, invocation } = installWorkerBackend();
    vi.spyOn(adapter, "checkDeckCompatibility").mockResolvedValue({ selected_format_compatible: true });
    const init = vi.spyOn(adapter, "initializeGame");
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    const refusal = "Player-resource change is not representable for player PlayerId(0)";
    io.nativeEnabled = route === "native fallback";
    const app = render(<GameProvider
      gameId={gameId}
      mode={io.nativeEnabled ? "ai" : "local"}
      formatConfig={FORMAT_DEFAULTS.Standard}
      onNoDeck={onNoDeck}
      onResumeFailed={onResumeFailed}
    ><div /></GameProvider>);

    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    const [post] = worker.commands("resumeLocalGame");
    app.unmount();
    await act(async () => { worker.refuseContinuation(post, refusal); });
    const outcome: unknown = await (invocation.mock.results[0]?.value as Promise<unknown>).catch((error: unknown) => error);
    expect(outcome).toEqual({ kind: "superseded" });
    await nextTimerTurn();

    expect(onNoDeck).not.toHaveBeenCalled();
    expect(onResumeFailed).not.toHaveBeenCalled();
    expect(io.records.get(savedKey)).toBe(saved);
    expect(io.records.get(checkpointsKey)).toBe(checkpoints);
    expect(io.set).not.toHaveBeenCalled();
    expect(io.setMany).not.toHaveBeenCalled();
    expect(io.del).not.toHaveBeenCalled();
    expect(io.delMany).not.toHaveBeenCalled();
    expect(init).not.toHaveBeenCalled();
    expect(io.controllerStart).not.toHaveBeenCalled();
  });

  it.each(["local", "native fallback"])("keeps the save after a worker reply flagged incompatible (route: %s)", async (route) => {
    const gameId = "incompatible-reply";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    const { adapter, worker, admitted, invocation } = installWorkerBackend();
    const init = vi.spyOn(adapter, "initializeGame");
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    const refusal = "Failed to restore GameState: RESTORE_INCOMPATIBLE_TAP_HISTORY: Load a save from before that permanent was first tapped.";
    io.nativeEnabled = route === "native fallback";
    render(<GameProvider gameId={gameId} mode={io.nativeEnabled ? "ai" : "local"} onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>);

    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    await act(async () => { worker.refuseRestore(worker.commands("resumeLocalGame")[0], refusal, true); });
    await expect(invocation.mock.results[0]?.value).rejects.toMatchObject({ code: AdapterErrorCode.RESTORE_INCOMPATIBLE, message: refusal });
    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith(`Could not restore saved game: ${refusal}`));
    expect(onNoDeck).not.toHaveBeenCalled();
    await nextTimerTurn();
    expect(io.records.get(savedKey)).toBe(saved);
    expect(io.records.get(checkpointsKey)).toBe(checkpoints);
    expect(io.delMany).not.toHaveBeenCalled();
    expect(init).not.toHaveBeenCalled();
    expect(io.controllerStart).not.toHaveBeenCalled();
  });

  it("reports a generic restore error without quoting an unclassified worker failure", async () => {
    const gameId = "unflagged-refusal";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    const { worker, admitted } = installWorkerBackend();
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    const refusal = "RESTORE_INCOMPATIBLE_ without a code";
    render(<GameProvider gameId={gameId} mode="local" onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>);

    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    await act(async () => { worker.refuseRestore(worker.commands("resumeLocalGame")[0], refusal, false); });
    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith("The saved game could not be restored."));
    expect(onNoDeck).not.toHaveBeenCalled();
    await nextTimerTurn();
    expect(io.records.get(savedKey)).toBe(saved);
    expect(io.records.get(checkpointsKey)).toBe(checkpoints);
    expect(io.delMany).not.toHaveBeenCalled();
  });

  it("calls neither callback when a pending saved-game read fails after unmount", async () => {
    const gameId = "late-read-failure";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    let rejectRead!: (error: Error) => void;
    const pendingRead = new Promise<unknown>((_resolve, reject) => { rejectRead = reject; });
    io.get.mockImplementation(async (key: string) => {
      if (key === savedKey) return pendingRead;
      return io.records.get(key);
    });
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    const app = render(<GameProvider gameId={gameId} mode="local" onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>);
    await waitFor(() => expect(io.get).toHaveBeenCalledWith(savedKey, expect.anything()));
    app.unmount();
    await act(async () => { rejectRead(new Error("read failed after unmount")); });
    await nextTimerTurn();

    expect(onResumeFailed).not.toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(io.records.get(savedKey)).toEqual(saved);
    expect(io.records.get(checkpointsKey)).toEqual(checkpoints);
  });

  it("calls onResumeFailed once under StrictMode when the saved game read fails", async () => {
    const gameId = "strict-mode-resume-failure";
    const { saved, savedKey, checkpoints, checkpointsKey } = seedSavedGame(gameId);
    io.get.mockImplementation(async (key: string) => {
      if (key === savedKey) throw new Error("read failed");
      return io.records.get(key);
    });
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    render(<StrictMode>
      <GameProvider gameId={gameId} mode="local" onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>
    </StrictMode>);

    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith(
      "The saved game could not be read.",
    ));
    await nextTimerTurn();
    expect(onResumeFailed).toHaveBeenCalledOnce();
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(io.records.get(savedKey)).toEqual(saved);
    expect(io.records.get(checkpointsKey)).toEqual(checkpoints);
  });

  it("calls onNoDeck and not onResumeFailed for a non-resume deck error", async () => {
    const gameId = "deck-error";
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    render(<GameProvider gameId={gameId} mode="local" onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>);

    await waitFor(() => expect(onNoDeck).toHaveBeenCalledOnce());
    expect(onNoDeck.mock.calls).toEqual([[]]);
    await nextTimerTurn();
    expect(onResumeFailed).not.toHaveBeenCalled();
  });

  it.each(["lost", "incomplete"] as const)("grants no cleanup when the admitted reply is %s", async (reply) => {
    const gameId = "lost-resume-reply";
    seedSavedGame(gameId);
    const { adapter, worker, admitted, settled, invocation } = installWorkerBackend();
    const projection = projectForeignGame(adapter);
    worker.live = "multiplayer";
    const app = render(<GameProvider gameId={gameId} mode="local"><div /></GameProvider>);

    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    expect(worker.commands("resumeLocalGame")).toHaveLength(1);
    const claim = currentEngineClaim();
    app.unmount();
    expect(currentEngineClaim()).toBe(claim);
    await act(async () => {
      if (reply === "lost") worker.onerror?.(new ErrorEvent("error", { message: "NOT_INITIALIZED: reply lost" }));
      else {
        const result = outcome(7, "valid");
        worker.result(worker.commands("resumeLocalGame")[0], {
          ...result, snapshot: { ...result.snapshot, localPosition: { ...result.snapshot.localPosition, position: "" } },
        });
      }
    });
    expect(settled).toHaveBeenCalledExactlyOnceWith({ kind: "unknown" });
    await expect(invocation.mock.results[0]?.value).resolves.toEqual({ kind: "superseded" });
    await nextTimerTurn();

    expect(worker.sent.map(({ type }) => type)).toEqual(["resumeLocalGame"]);
    expect(worker.live).toBe("multiplayer");
    expect(currentEngineClaim()).toBe(claim);
    expect(useGameStore.getState()).toMatchObject(projection);
    expect(io.controllerStart).not.toHaveBeenCalled();
  });

  it.each([false, true])("qualifies late unpublished cleanup by its installation (token replaced in queue: %s)", async (replaced) => {
    const gameId = "late-installation";
    const { saved, savedKey } = seedSavedGame(gameId);
    const { adapter, worker, admitted, settled, invocation } = installWorkerBackend();
    const projection = projectForeignGame(adapter);
    worker.holdReset = true;
    const app = render(<GameProvider gameId={gameId} mode="local"><div /></GameProvider>);

    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    const [post] = worker.commands("resumeLocalGame");
    const { prompt, pendingAbilityChoice } = projectPromptOverlay();
    const claim = currentEngineClaim();
    app.unmount();
    expect(currentEngineClaim()).toBe(claim);
    expect(worker.commands("resetGame")).toHaveLength(0);
    const reply = outcome(7, "valid");
    const original = reply.snapshot.localPosition!;
    await act(async () => { worker.install(post, reply); });
    expect(settled).toHaveBeenCalledExactlyOnceWith({ kind: "installed", clearIfCurrent: expect.any(Function) });
    await expect(invocation.mock.results[0]?.value).resolves.toEqual({ kind: "superseded" });
    expect(worker.live).toBe(original);
    const [reset] = worker.commands("resetGame");
    expect(reset).toMatchObject({ expectedInstallation: original.installation });
    const successor = { ...original, installation: "new-owner" };
    if (replaced) worker.live = successor;
    expect(worker.finishReset(reset)).toBe(!replaced);
    expect(worker.live).toBe(replaced ? successor : null);
    await nextTimerTurn();

    expect(worker.commands("resetGame")).toHaveLength(1);
    expect(currentEngineClaim()).toBe(claim);
    expect(useGameStore.getState()).toMatchObject(projection);
    expect(useGameStore.getState()).toMatchObject(prompt);
    expect(useUiStore.getState().pendingAbilityChoice).toBe(pendingAbilityChoice);
    expect(io.records.get(savedKey)).toBe(saved);
    expect(io.controllerStart).not.toHaveBeenCalled();
  });

  it.each(["before", "after"] as const)("leaves the engine empty when the successor's save cannot be read (first reply %s the failed read)", async (reply) => {
    const gameId = "superseded-before-unreadable";
    const successorId = "unreadable-successor";
    const { savedKey, saved } = seedSavedGame(gameId);
    const { worker, admitted } = installWorkerBackend();
    const app = render(<GameProvider gameId={gameId} mode="local"><div /></GameProvider>);
    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    const [post] = worker.commands("resumeLocalGame");
    // The worker takes messages in order: a reset runs after the resume ahead of it.
    worker.holdReset = true;
    let rejectRead!: (error: Error) => void;
    const successorRead = vi.fn(() => new Promise((_, reject) => { rejectRead = reject; }));
    io.get.mockImplementation(async (key: string) => key === GAME_KEY_PREFIX + successorId ? successorRead() : io.records.get(key));
    const onResumeFailed = vi.fn();
    app.rerender(<GameProvider gameId={successorId} mode="local" onResumeFailed={onResumeFailed}><div /></GameProvider>);
    await waitFor(() => expect(successorRead).toHaveBeenCalledOnce());
    const answer = outcome(7, "valid");
    const install = () => act(async () => { worker.install(post, answer); });

    if (reply === "before") await install();
    await act(async () => { rejectRead(new Error("read failed")); });
    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith("The saved game could not be read."));
    if (reply === "after") await install();

    expect(worker.sent.map((command) => command.type)).toEqual(["resumeLocalGame", "resetGame"]);
    await act(async () => { worker.finishReset(worker.commands("resetGame")[0]); });
    expect(worker.live).toBeNull();
    expect(io.records.get(savedKey)).toBe(saved);
  });

  it("reports the unreadable save once when the engine reset fails too", async () => {
    const gameId = "unreadable-with-failing-reset";
    const { savedKey } = seedSavedGame(gameId);
    io.get.mockImplementation(async (key: string) => {
      if (key === savedKey) throw new Error("read failed");
      return io.records.get(key);
    });
    const { resetGame } = installBackend({ resumeLocalGame: vi.fn() });
    const resetError = new Error("worker gone");
    resetGame.mockRejectedValue(resetError);
    const warn = vi.spyOn(console, "warn");
    const onResumeFailed = vi.fn();
    render(<GameProvider gameId={gameId} mode="local" onResumeFailed={onResumeFailed}><div /></GameProvider>);

    await waitFor(() => expect(warn).toHaveBeenCalledWith("Could not clear the unpublished saved game", resetError));
    expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith("The saved game could not be read.");
    warn.mockRestore();
  });

  it.each(["provider effect", "engine claim"] as const)("does not issue a deferred reset after a successor %s", async (successor) => {
    const gameId = "late-before-next-provider";
    const successorId = "next-provider";
    seedSavedGame(gameId);
    const { adapter, worker, admitted, settled } = installWorkerBackend();
    const projection = projectForeignGame(adapter);
    const app = render(<GameProvider gameId={gameId} mode="local"><div /></GameProvider>);
    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    const [post] = worker.commands("resumeLocalGame");
    const claim = currentEngineClaim();
    let releaseNext!: (value: unknown) => void;
    const nextRead = vi.fn(() => new Promise((resolve) => { releaseNext = resolve; }));
    io.get.mockImplementation(async (key: string) => key === GAME_KEY_PREFIX + successorId ? nextRead() : io.records.get(key));
    if (successor === "provider effect") {
      app.rerender(<GameProvider gameId={successorId} mode="local"><div /></GameProvider>);
      await waitFor(() => expect(nextRead).toHaveBeenCalledOnce());
      expect(currentEngineClaim()).toBe(claim);
    } else {
      app.unmount();
      expect(claimEngine()).toBe(claim + 1);
    }

    const reply = outcome(7, "valid");
    await act(async () => { worker.install(post, reply); });
    expect(settled).toHaveBeenCalledExactlyOnceWith({ kind: "installed", clearIfCurrent: expect.any(Function) });
    await nextTimerTurn();
    expect(worker.sent).toEqual([post]);
    expect(worker.live).toBe(reply.snapshot.localPosition);
    expect(currentEngineClaim()).toBe(successor === "provider effect" ? claim : claim + 1);
    expect(useGameStore.getState()).toMatchObject(projection);
    expect(io.controllerStart).not.toHaveBeenCalled();
    if (successor === "provider effect") await act(async () => { releaseNext(undefined); });
  });

  it.each([
    { reentrant: false, route: "local" },
    { reentrant: true, route: "local" },
    { reentrant: false, route: "native fallback" },
  ])("releases its published game before controller start (route: $route, unmount in notification: $reentrant)", async ({ reentrant, route }) => {
    const gameId = "published-local-resume";
    const { saved, savedKey } = seedSavedGame(gameId);
    const { adapter, worker, admitted } = installWorkerBackend();
    let releaseWrite!: (value: unknown) => void;
    const firstWrite = vi.fn(() => new Promise((resolve) => { releaseWrite = resolve; }));
    io.get.mockImplementation(async (key: string) => key === "phase-full-terminal-cleanup:" + gameId
      ? firstWrite() : io.records.get(key));
    io.nativeEnabled = route === "native fallback";
    const app = render(<GameProvider gameId={gameId} mode={io.nativeEnabled ? "ai" : "local"}><div /></GameProvider>);
    await waitFor(() => expect(admitted).toHaveBeenCalledOnce());
    const [post] = worker.commands("resumeLocalGame");
    const claim = currentEngineClaim();
    const removePublishedOwner = vi.fn(() => {
      expect(useGameStore.getState()).toMatchObject({ adapter, gameId, gameState: { turn_number: 8 } });
      projectPromptOverlay();
      if (io.nativeEnabled) useMultiplayerStore.getState().setStateWithheld({ revision: 42, reason: "State was withheld" });
      app.unmount();
      expect(currentEngineClaim()).toBe(claim + 1);
      expect(worker.commands("resetGame")).toEqual([expect.not.objectContaining({ expectedInstallation: expect.anything() })]);
      expect(worker.live).toBeNull();
      expect(useGameStore.getState().gameId).toBe(gameId);
      expect(useGameStore.getState()).toMatchObject({ waitingFor: null, legalActions: [], restoredStackAutomation: null });
      expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
      expect(useMultiplayerStore.getState().stateWithheld).toBeNull();
    });
    const unsubscribe = reentrant ? useGameStore.subscribe((next, previous) => {
      if (next.gameId === gameId && previous.gameId !== gameId) removePublishedOwner();
    }) : undefined;
    try {
      await act(async () => { worker.install(post, outcome(8, "valid")); });
      if (reentrant) {
        expect(firstWrite).not.toHaveBeenCalled();
      } else {
        await waitFor(() => expect(firstWrite).toHaveBeenCalledOnce());
        removePublishedOwner();
        await act(async () => { releaseWrite(undefined); });
      }
      expect(removePublishedOwner).toHaveBeenCalledOnce();
      await nextTimerTurn();
      expect(useGameStore.getState()).toMatchObject({ adapter: null, gameId: null, gameState: null });
      expect(currentEngineClaim()).toBe(claim + 1);
      expect(io.records.get(savedKey)).toBe(saved);
      expect(io.controllerStart).not.toHaveBeenCalled();
    } finally {
      unsubscribe?.();
    }
  });

  it.each(["same", "distinct", "contended"] as const)("preserves the successor with a %s game ID while the canceled resume waits on its write", async (route) => {
    const gameId = "first-save";
    if (route === "contended") vi.stubGlobal("navigator", { locks: new FifoWebLocks() });
    const successorId = route === "distinct" ? "second-save" : gameId;
    const savedKey = GAME_KEY_PREFIX + gameId;
    const original = { state: buildGameState({ turn_number: 4 }) };
    io.records.set(savedKey, original);
    io.records.set(GAME_KEY_PREFIX + successorId, original);
    const old = outcome(5, "valid");
    const next = outcome(6, "valid");
    const backend = { resumeLocalGame: vi.fn().mockResolvedValueOnce(old).mockResolvedValueOnce(next) };
    installBackend(backend);

    let releaseWrite!: () => void;
    const tombstoneRead = vi.fn(() => new Promise((resolve) => {
      releaseWrite = () => resolve(undefined);
    }));
    let blocked = false;
    io.get.mockImplementation(async (key: string) => {
      if (!blocked && key === "phase-full-terminal-cleanup:" + gameId) {
        blocked = true;
        return tombstoneRead();
      }
      return io.records.get(key);
    });
    const app = render(<GameProvider gameId={gameId} mode="local"><div /></GameProvider>);
    await waitFor(() => expect(tombstoneRead).toHaveBeenCalledOnce());
    // A save in another tab queues behind the old resume's shared lock. The
    // successor cannot get its shared read until that exclusive request runs.
    const otherSave = vi.fn(async () => {});
    const writing = route === "contended" ? navigator.locks.request(savedKey, { mode: "exclusive" }, otherSave) : undefined;
    app.rerender(<GameProvider gameId={successorId} mode="local" difficulty="Hard"><div /></GameProvider>);
    await waitFor(() => expect(backend.resumeLocalGame).toHaveBeenCalledTimes(2));
    if (route === "contended") {
      expect(otherSave).toHaveBeenCalledOnce();
      await writing;
    }
    if (route === "same") expect(io.controllerStart).not.toHaveBeenCalled();
    releaseWrite();

    await waitFor(() => expect(io.controllerStart).toHaveBeenCalledOnce());
    expect(useGameStore.getState().gameState?.turn_number).toBe(6);
    expect(io.set).toHaveBeenCalledOnce();
    expect(io.records.get(GAME_KEY_PREFIX + successorId)).toMatchObject({ state: { turn_number: 6 } });
    if (route === "distinct") expect(io.records.get(savedKey)).toEqual(original);
    expect(useAppNotificationStore.getState().notification).toBeNull();
  });
});
