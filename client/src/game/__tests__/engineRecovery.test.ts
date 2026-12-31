import { get as idbGet, set as idbSet } from "idb-keyval";
import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  AdapterError,
  AdapterErrorCode,
  nextSnapshotSeq,
  type EngineAdapter,
  type EngineSnapshot,
  type FormatConfig,
  type GameState,
  type LegalActionsResult,
  type LocalMutationResult,
  type LocalResumeInstall,
  type RestoredGameStateResult,
} from "../../adapter/types";
import { FifoWebLocks } from "../../test/helpers/fifoWebLocks";
import { GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX } from "../../constants/storage";
import { canUndo, getLocalGameBinding, requestLocalMutationPublication, retireLocalGameBinding, submitLocalMutation, useGameStore } from "../../stores/gameStore";
import { currentEngineClaim, isEngineRecovering } from "../../stores/engineRecoveryGate";
import * as telemetry from "../../services/telemetry";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { attemptStateRehydrate, onEngineLost, onNonFatalPanic, RECOVERY_DEADLINE_MS, routePanic } from "../engineRecovery";
import { dispatchAction, dispatchInteraction, restoreGameState } from "../dispatch";

const idb = vi.hoisted(() => ({ records: new Map<string, unknown>() }));

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn(async (key: string) => idb.records.get(key)),
  set: vi.fn().mockResolvedValue(undefined),
}));

const PRIORITY = buildPriorityWaitingFor({ data: { player: 0 } });
const LEGAL = buildLegalActionsResult({ actions: [] }) as LegalActionsResult;
const NOOP_PRESENTATION: RestoredGameStateResult["presentation"] = {
  outcome: "noop",
  automatedResolutionCount: 0,
  omittedEventCount: 0,
  logEntries: [],
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise;
  });
  return { promise, resolve };
}

function save(gameId: string, state: GameState) {
  idb.records.set(GAME_KEY_PREFIX + gameId, state);
}

function checkpoints(gameId: string, states: GameState[]) {
  idb.records.set(GAME_CHECKPOINTS_PREFIX + gameId, states);
}

/** A viewer projection of the board: what the screen holds, never a save. */
function projection(turn: number): GameState {
  return buildGameState({ waiting_for: PRIORITY, turn_number: turn });
}

function refuseFirstRead() {
  const locks = new FifoWebLocks();
  const request = vi.spyOn(locks, "request").mockRejectedValueOnce(new DOMException("Lock refused", "SecurityError"));
  vi.stubGlobal("navigator", { locks });
  return request;
}

describe("engine recovery from the trusted save", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    idb.records.clear();
    useGameStore.getState().reset();
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
  });

  it("restores the saved game, not the viewer's projection on screen", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("g1", trusted);
    const restored: GameState[] = [];
    const adapter = buildEngineAdapterMock(trusted, {
      restoreState: vi.fn(async (state: GameState) => {
        restored.push(state);
      }),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "g1",
      gameSessionGeneration: 1,
    });

    await expect(attemptStateRehydrate()).resolves.toBe(true);

    expect(restored).toHaveLength(1);
    expect(restored[0].turn_number).toBe(3);
  });

  it("refuses to restore when there is no trusted save, even with a board on screen", async () => {
    const adapter = buildEngineAdapterMock(projection(5));
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "no-save",
      gameSessionGeneration: 1,
    });

    await expect(attemptStateRehydrate()).resolves.toBe(false);
    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("restores the turn checkpoint when the game lock is refused once", async () => {
    const gameId = "legacy-lock";
    const checkpoint = projection(4);
    checkpoints(gameId, [checkpoint]);
    const adapter = buildEngineAdapterMock(checkpoint);
    useGameStore.setState({ adapter, gameMode: "local", gameState: null, gameId, gameSessionGeneration: 1 });
    const request = refuseFirstRead();
    try {
      expect(await attemptStateRehydrate()).toBe(true);
      expect(request.mock.calls.slice(0, 2).map(([key]) => key)).toEqual([GAME_KEY_PREFIX + gameId, GAME_KEY_PREFIX + gameId]);
      expect(adapter.restoreState).toHaveBeenCalledWith(checkpoint);
      expect(useGameStore.getState().gameState?.turn_number).toBe(4);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("retries the current save before falling back to a previous turn", async () => {
    const gameId = "legacy-current";
    const current = projection(6);
    save(gameId, current);
    checkpoints(gameId, [projection(4)]);
    const adapter = buildEngineAdapterMock(current);
    useGameStore.setState({ adapter, gameMode: "local", gameState: null, gameId, gameSessionGeneration: 1 });
    refuseFirstRead();
    try {
      expect(await attemptStateRehydrate()).toBe(true);
      expect(adapter.restoreState).toHaveBeenCalledWith(current);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("migrates a pre-v42 checkpoint before the real restore path", async () => {
    const checkpoint = buildGameState({ waiting_for: PRIORITY, turn_number: 4 });
    checkpoint.format_config = {
      ...checkpoint.format_config,
      format: "CommanderDraft",
      command_zone: true,
      deck_size: 60 as never,
    } as FormatConfig;
    checkpoints("legacy-checkpoint", [checkpoint]);

    const restored: GameState[] = [];
    const adapter = buildEngineAdapterMock(checkpoint, {
      restoreState: vi.fn(async (state: GameState) => {
        restored.push(state);
      }),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: null,
      gameId: "legacy-checkpoint",
      gameSessionGeneration: 1,
    });

    await expect(attemptStateRehydrate()).resolves.toBe(true);
    expect(restored).toHaveLength(1);
    expect(restored[0]).toMatchObject({
      format_config: { deck_size: { type: "Minimum", data: 60 } },
    });
  });

  it("fences the old queue and session before publishing the restored board", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("g2", trusted);
    const onScreen = projection(5);
    const adapter = buildEngineAdapterMock(trusted);
    useGameStore.setState({
      adapter,
      gameMode: "ai",
      gameState: onScreen,
      gameId: "g2",
      gameSessionGeneration: 40,
      stateHistory: [{ state: onScreen, undoWindow: 0, logSeq: 0, scope: "legacy-test" }],
      rewindTargets: [],
    });
    // Recorded, not asserted inline: recovery swallows a throw as a failure.
    const seenAtFence: { board?: GameState | null; generation?: number } = {};
    const fence = vi.fn(() => {
      const current = useGameStore.getState();
      seenAtFence.board = current.gameState;
      seenAtFence.generation = current.gameSessionGeneration;
    });

    await expect(attemptStateRehydrate(fence)).resolves.toBe(true);

    expect(fence).toHaveBeenCalledOnce();
    // The old queue is fenced while the old board and session are still live.
    expect(seenAtFence).toEqual({ board: onScreen, generation: 40 });
    const after = useGameStore.getState();
    expect(after.gameSessionGeneration).not.toBe(40);
    expect(after.gameState?.turn_number).toBe(3);
    expect(after.stateHistory).toEqual([]);
    expect(after.turnCheckpoints).toEqual([]);
  });

  it("installs local priority preferences before the restored automation runs", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("g3", trusted);
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    const order: string[] = [];
    const adapter = buildEngineAdapterMock(trusted, {
      submitAction: vi.fn(async (action) => {
        order.push(action.type);
        return { events: [] };
      }),
      resumeRestoredGameState: vi.fn(async () => {
        order.push("resume");
        return {
          snapshot: { state: trusted, legalResult: LEGAL, seq: nextSnapshotSeq() },
          presentation: NOOP_PRESENTATION,
        };
      }),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameId: "g3",
      gameSessionGeneration: 1,
    });

    await expect(attemptStateRehydrate()).resolves.toBe(true);

    expect(order).toEqual(["SetPriorityPassingMode", "resume"]);
  });

  it("drops a restored automation snapshot after the game session changes", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("old-game", trusted);
    const replacementState = buildGameState({ waiting_for: PRIORITY, turn_number: 8 });
    const resumed = deferred<RestoredGameStateResult>();
    const oldAdapter = buildEngineAdapterMock(trusted, {
      resumeRestoredGameState: vi.fn(() => resumed.promise),
    });
    const newAdapter = { dispose: vi.fn() } as unknown as EngineAdapter;
    const fence = vi.fn();

    useGameStore.setState({
      adapter: oldAdapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "old-game",
      gameSessionGeneration: 17,
      lastCommittedSeq: 20,
      restoredStackAutomation: null,
    });

    const recovery = attemptStateRehydrate(fence);
    await vi.waitFor(() => expect(oldAdapter.resumeRestoredGameState).toHaveBeenCalledOnce());
    expect(oldAdapter.restoreState).toHaveBeenCalledWith(trusted);

    useGameStore.setState({
      adapter: newAdapter,
      gameState: replacementState,
      gameSessionGeneration: 18,
      lastCommittedSeq: 30,
      restoredStackAutomation: null,
    });
    resumed.resolve({
      snapshot: { state: trusted, legalResult: LEGAL, seq: 99 } satisfies EngineSnapshot,
      presentation: { ...NOOP_PRESENTATION, outcome: "progressed", automatedResolutionCount: 1 },
    });

    await expect(recovery).resolves.toBe(true);
    expect(fence).not.toHaveBeenCalled();
    expect(useGameStore.getState().adapter).toBe(newAdapter);
    expect(useGameStore.getState().gameState).toBe(replacementState);
    expect(useGameStore.getState().lastCommittedSeq).toBe(30);
    expect(useGameStore.getState().restoredStackAutomation).toBeNull();
  });
});

describe("recovery gate", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    idb.records.clear();
    useGameStore.getState().reset();
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
  });

  it("holds back a choice made on the old board while the save is being restored", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("gate", trusted);
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(trusted, {
      restoreState: vi.fn(() => restoring.promise),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "gate",
      gameSessionGeneration: 1,
    });

    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledOnce());
    expect(isEngineRecovering(useGameStore.getState())).toBe(true);

    // A click on the board that is about to be replaced never reaches the
    // engine: its commit would be dropped with the old session.
    await expect(dispatchAction({ type: "PassPriority" })).resolves.toBeUndefined();
    expect(adapter.submitAction).not.toHaveBeenCalled();

    restoring.resolve();
    await expect(recovery).resolves.toBe(true);
    expect(isEngineRecovering(useGameStore.getState())).toBe(false);
    expect(useGameStore.getState().engineRecoverySession).toBeNull();
  });

  it("clears the gate when recovery fails", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("gate-fail", trusted);
    const adapter = buildEngineAdapterMock(trusted, {
      restoreState: vi.fn(async () => {
        throw new Error("restore refused");
      }),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "gate-fail",
      gameSessionGeneration: 1,
    });

    await expect(attemptStateRehydrate()).resolves.toBe(false);
    expect(isEngineRecovering(useGameStore.getState())).toBe(false);
    expect(useGameStore.getState().engineRecoverySession).toBeNull();
  });

  it("clears the gate when the game is replaced under a recovery, and does not allow undo meanwhile", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("swap", trusted);
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(trusted, {
      restoreState: vi.fn(() => restoring.promise),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "swap",
      gameSessionGeneration: 1,
      stateHistory: [{ state: projection(4), undoWindow: 0, logSeq: 0, scope: "legacy-test" }],
    });

    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledOnce());
    // An undo would restore a second state into the engine mid-recovery.
    expect(canUndo(useGameStore.getState())).toBe(false);

    // The player starts another game with a new adapter before recovery ends.
    useGameStore.setState({ adapter: buildEngineAdapterMock(projection(1)), gameSessionGeneration: 2 });
    restoring.resolve();
    await recovery;

    expect(isEngineRecovering(useGameStore.getState())).toBe(false);
    expect(useGameStore.getState().engineRecoverySession).toBeNull();
  });

  it("does not hold back a game that replaces the session while the old restore is still pending", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("old-game", trusted);
    const restoring = deferred<void>();
    const oldAdapter = buildEngineAdapterMock(trusted, {
      restoreState: vi.fn(() => restoring.promise),
    });
    useGameStore.setState({
      adapter: oldAdapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "old-game",
      gameSessionGeneration: 1,
    });
    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(oldAdapter.restoreState).toHaveBeenCalledOnce());

    // A new game starts on a new adapter while the old restore never answers.
    const newGame = buildGameState({ waiting_for: PRIORITY, turn_number: 1 });
    const newAdapter = buildEngineAdapterMock(newGame);
    useGameStore.setState({
      adapter: newAdapter,
      gameState: newGame,
      gameId: "new-game",
      gameSessionGeneration: 2,
    });

    await dispatchAction({ type: "PassPriority" });
    expect(newAdapter.submitAction).toHaveBeenCalledOnce();

    restoring.resolve();
    await recovery;
    expect(useGameStore.getState().adapter).toBe(newAdapter);
  });

  it("refuses an interaction made on the board a recovery is replacing", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("interaction", trusted);
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(trusted, {
      restoreState: vi.fn(() => restoring.promise),
    });
    const submitInteraction = vi.fn();
    Object.assign(adapter, { submitInteraction });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "interaction",
      gameSessionGeneration: 1,
    });
    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledOnce());

    await expect(dispatchInteraction({} as never)).resolves.toEqual({ status: "stale" });
    expect(submitInteraction).not.toHaveBeenCalled();

    restoring.resolve();
    await recovery;
  });

  it("starts its own restore for a session that replaced the one a recovery began under", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("keyed", trusted);
    const firstRestore = deferred<void>();
    const adapter = buildEngineAdapterMock(trusted, {
      restoreState: vi
        .fn<EngineAdapter["restoreState"]>()
        .mockImplementationOnce(() => firstRestore.promise)
        .mockResolvedValue(undefined),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "keyed",
      gameSessionGeneration: 1,
    });
    const first = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledOnce());

    // Same adapter, new session (a restore of a saved state, say), engine lost again.
    useGameStore.setState({ gameSessionGeneration: 2 });
    const second = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledTimes(2));

    firstRestore.resolve();
    await expect(second).resolves.toBe(true);
    await first;
  });

  it("reports an engine loss when the restored board is refused", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("refused", trusted);
    const adapter = buildEngineAdapterMock(trusted);
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "refused",
      gameSessionGeneration: 1,
      // A commit newer than anything the restore can read has already landed.
      lastCommittedSeq: Number.MAX_SAFE_INTEGER,
    });
    const lost = vi.fn();
    const off = onEngineLost(lost);

    await expect(attemptStateRehydrate()).resolves.toBe(false);
    off();

    expect(lost).toHaveBeenCalledWith({ reason: "recovery-commit-refused", panic: undefined });
    expect(useGameStore.getState().gameState?.turn_number).toBe(5);
  });

  it("installs preferences and resumes the saved game's automation while a shortcut offer is open", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("frozen", trusted);
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    const frozenLegal = {
      ...LEGAL,
      viewerInteraction: { waitingForKind: { simultaneous: null, terminal: false, code: "shortcut" } },
    } as unknown as LegalActionsResult;
    const resume = vi.fn(async () => ({
      snapshot: { state: trusted, legalResult: frozenLegal, seq: nextSnapshotSeq() },
      presentation: NOOP_PRESENTATION,
    }));
    const adapter = buildEngineAdapterMock(trusted, {
      getSnapshot: vi.fn(async () => ({ state: trusted, legalResult: frozenLegal, seq: nextSnapshotSeq() })),
      resumeRestoredGameState: resume,
    });
    useGameStore.setState({ adapter, gameMode: "local", gameId: "frozen", gameSessionGeneration: 1 });

    await expect(attemptStateRehydrate()).resolves.toBe(true);

    expect(adapter.submitAction).toHaveBeenCalledWith(
      { type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } },
      expect.anything(),
    );
    expect(resume).toHaveBeenCalledOnce();
  });

  it("shares one restore between callers that lose the engine together", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("single", trusted);
    const adapter = buildEngineAdapterMock(trusted);
    useGameStore.setState({
      adapter,
      gameMode: "ai",
      gameState: projection(5),
      gameId: "single",
      gameSessionGeneration: 1,
    });

    const [first, second] = await Promise.all([attemptStateRehydrate(), attemptStateRehydrate()]);

    expect([first, second]).toEqual([true, true]);
    expect(adapter.restoreState).toHaveBeenCalledOnce();
  });

  it("does not restore over an undo in progress", async () => {
    save("undoing", buildGameState({ waiting_for: PRIORITY, turn_number: 3 }));
    const adapter = buildEngineAdapterMock(projection(5));
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "undoing",
      gameSessionGeneration: 1,
      pendingUndoId: 7,
    });

    await expect(attemptStateRehydrate()).resolves.toBe(false);
    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("keeps a restored game when a saved preference cannot be installed", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 3 });
    save("prefs", trusted);
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    const resume = vi.fn(async () => ({
      snapshot: { state: trusted, legalResult: LEGAL, seq: nextSnapshotSeq() },
      presentation: NOOP_PRESENTATION,
    }));
    const adapter = buildEngineAdapterMock(trusted, {
      submitAction: vi.fn(async () => {
        throw new Error("preference refused");
      }),
      resumeRestoredGameState: resume,
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameId: "prefs",
      gameSessionGeneration: 1,
    });
    vi.spyOn(console, "warn").mockImplementation(() => undefined);

    await expect(attemptStateRehydrate()).resolves.toBe(true);
    expect(resume).toHaveBeenCalledOnce();
  });
});

describe("routePanic", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    idb.records.clear();
    useGameStore.getState().reset();
  });

  it("keeps a surviving game: a panic in a side path never rewinds it to the save", async () => {
    save("live", buildGameState({ waiting_for: PRIORITY, turn_number: 2 }));
    const live = buildGameState({ waiting_for: PRIORITY, turn_number: 6 });
    const adapter = buildEngineAdapterMock(live);
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(6),
      gameId: "live",
      gameSessionGeneration: 1,
    });
    const nonFatal = vi.fn();
    const off = onNonFatalPanic(nonFatal);

    await routePanic("submitAction-panic", "side path");
    off();

    expect(adapter.restoreState).not.toHaveBeenCalled();
    expect(useGameStore.getState().gameState?.turn_number).toBe(6);
    expect(nonFatal).toHaveBeenCalledOnce();
  });

  it("does not publish its live probe while a recovery owns the session", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 2 });
    save("owned", trusted);
    const live = buildGameState({ waiting_for: PRIORITY, turn_number: 6 });
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(live, {
      restoreState: vi.fn(() => restoring.promise),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "owned",
      gameSessionGeneration: 1,
    });
    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledOnce());

    // A second panic arrives mid-restore.
    await routePanic("getSnapshot-panic", "second panic");

    // The restored board is published by the recovery's own commit, not here.
    expect(useGameStore.getState().gameState?.turn_number).toBe(5);

    restoring.resolve();
    await recovery;
  });

  it("does not restore into an adapter that was bound after the probe began", async () => {
    save("probed", buildGameState({ waiting_for: PRIORITY, turn_number: 2 }));
    let failProbe!: (err: unknown) => void;
    const loseState = new Promise<EngineSnapshot>((_, reject) => { failProbe = reject; });
    const oldAdapter = buildEngineAdapterMock(projection(5), {
      getSnapshot: vi.fn(() => loseState),
    });
    const newAdapter = buildEngineAdapterMock(projection(1));
    useGameStore.setState({
      adapter: oldAdapter,
      gameMode: "local",
      gameState: projection(5),
      gameId: "probed",
      gameSessionGeneration: 1,
    });

    const panic = routePanic("submitAction-panic", "panic");
    await vi.waitFor(() => expect(oldAdapter.getSnapshot).toHaveBeenCalledOnce());
    // `initGame` binds the new adapter before it advances the generation.
    useGameStore.setState({ adapter: newAdapter });
    failProbe(new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", true));
    await panic;

    expect(newAdapter.restoreState).not.toHaveBeenCalled();
    expect(oldAdapter.restoreState).not.toHaveBeenCalled();
  });

  it("stays quiet when the live probe's board is older than what the store already holds", async () => {
    const live = buildGameState({ waiting_for: PRIORITY, turn_number: 6 });
    const adapter = buildEngineAdapterMock(live);
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(6),
      gameId: "newer",
      gameSessionGeneration: 1,
      lastCommittedSeq: Number.MAX_SAFE_INTEGER,
    });
    const nonFatal = vi.fn();
    const lost = vi.fn();
    const offNonFatal = onNonFatalPanic(nonFatal);
    const offLost = onEngineLost(lost);

    await routePanic("submitAction-panic", "side path");
    offNonFatal();
    offLost();

    // The engine is alive and ahead of the probe: no restore, toast or modal.
    expect(adapter.restoreState).not.toHaveBeenCalled();
    expect(nonFatal).not.toHaveBeenCalled();
    expect(lost).not.toHaveBeenCalled();
  });

  it("restores the save only when the engine confirms its state is gone", async () => {
    const trusted = buildGameState({ waiting_for: PRIORITY, turn_number: 2 });
    save("lost", trusted);
    let lost = true;
    const adapter = buildEngineAdapterMock(trusted, {
      getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => {
        if (lost) throw new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", true);
        return { state: trusted, legalResult: LEGAL, seq: nextSnapshotSeq() };
      }),
      restoreState: vi.fn(async () => {
        lost = false;
      }),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: projection(6),
      gameId: "lost",
      gameSessionGeneration: 1,
    });

    await routePanic("submitAction-panic", "state gone");

    expect(adapter.restoreState).toHaveBeenCalledWith(trusted);
    expect(useGameStore.getState().gameState?.turn_number).toBe(2);
  });
});

const presentation = { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] } as const;

function pair(turn: number, installation: string): EngineSnapshot {
  const state = buildGameState({ turn_number: turn });
  return {
    state,
    legalResult: buildLegalActionsResult(),
    localPosition: mockLocalPosition(state, installation),
    seq: nextSnapshotSeq(),
  };
}

function installed(snapshot: EngineSnapshot, positionUnchanged = true): LocalResumeInstall {
  return {
    kind: "installed",
    result: {
      snapshot, positionUnchanged, presentation: { ...presentation, logEntries: [] }, eligible: [],
      persistence: { kind: "captured", captured: { state: snapshot.state } },
    },
  };
}

async function setup() {
  const a = pair(3, "installed-A");
  const resume = vi.fn().mockResolvedValueOnce(installed(a));
  const adapter = buildEngineAdapterMock(a.state, {
    mutateLocal: vi.fn(), resumeLocalGame: resume,
  });
  useGameStore.setState({ gameMode: "local" });
  await useGameStore.getState().resumeGame("owned-game", adapter, { state: a.state });
  const binding = getLocalGameBinding();
  expect(binding).toBeDefined();
  return { a, adapter, binding: binding!, resume };
}

describe("engine recovery session fencing", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useGameStore.getState().reset();
  });

  it("retires a pending same-adapter automatic recovery after explicit import", async () => {
    const { a, adapter, binding, resume } = await setup();
    const recovering = deferred<LocalResumeInstall>();
    resume.mockReturnValueOnce(recovering.promise);
    const recovery = attemptStateRehydrate(binding);
    expect(resume.mock.calls[1][0]).toEqual({ state: a.state });
    expect(resume.mock.calls[1][3]).toEqual({ installation: "installed-A" });

    const b = pair(8, "imported-B");
    adapter.getSnapshot.mockResolvedValueOnce(b);
    await expect(restoreGameState(b.state, { source: "external" })).resolves.toBeNull();
    recovering.resolve(installed(pair(4, "recovered-A"), false));

    await expect(recovery).resolves.toEqual({ kind: "superseded" });
    expect(useGameStore.getState().gameState).toBe(b.state);
    expect(getLocalGameBinding()?.installation).toBe("imported-B");
    expect(useGameStore.getState().restoredStackAutomation).toBeNull();
  });

  it.each(["missing", "retired"] as const)("refuses the legacy recovery routes for a %s typed binding", async (disposition) => {
    const trusted = pair(8, "durable");
    const lost = vi.fn();
    const offLost = onEngineLost(lost);
    const adapter = disposition === "retired"
      ? (await setup()).adapter
      : buildEngineAdapterMock(trusted.state, { mutateLocal: vi.fn() });
    if (disposition === "retired") retireLocalGameBinding();
    else useGameStore.setState({ adapter, gameMode: "local", gameId: "owned-game", gameState: projection(1) });
    save("owned-game", trusted.state);
    vi.clearAllMocks();
    const before = useGameStore.getState();
    const fence = vi.fn();
    try {
      await expect(attemptStateRehydrate(fence)).resolves.toBe(false);
      await routePanic("unbound-typed-panic", "original diagnostic", fence);
      expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "unbound-typed-panic", panic: "original diagnostic" });
      expect(idbGet).not.toHaveBeenCalled();
      expect(adapter.getSnapshot).not.toHaveBeenCalled();
      expect(adapter.restoreState).not.toHaveBeenCalled();
      expect(fence).not.toHaveBeenCalled();
      expect(useGameStore.getState()).toBe(before);
      expect(isEngineRecovering(before)).toBe(false);
    } finally {
      offLost();
    }
  });

  it("lets a generic report join a typed flight after the public binding is suspended", async () => {
    const { a, binding, resume } = await setup();
    const physical = deferred<LocalResumeInstall>();
    resume.mockReturnValueOnce(physical.promise);
    const installing = attemptStateRehydrate(binding);
    expect(getLocalGameBinding()).toBeUndefined();
    const fence = vi.fn();
    const joined = attemptStateRehydrate(fence);
    expect(resume).toHaveBeenCalledTimes(2); // setup and the one physical recovery
    expect(fence).not.toHaveBeenCalled();
    const expected = pair(a.state.turn_number, "joined-installation");
    physical.resolve(installed(expected));
    await expect(installing).resolves.toMatchObject({ kind: "installed", snapshot: expected });
    await expect(joined).resolves.toBe(true);
    expect(fence).toHaveBeenCalledOnce();
    expect(isEngineRecovering(useGameStore.getState())).toBe(false);
  });

  it.each(["already settled", "late physical settlement"] as const)("permanently retires the typed deadline owner (%s)", async (ordering) => {
    const { a, adapter, binding, resume } = await setup();
    save("owned-game", a.state);
    checkpoints("owned-game", [a.state]);
    const gameKey = GAME_KEY_PREFIX + "owned-game";
    const ringKey = GAME_CHECKPOINTS_PREFIX + "owned-game";
    const oldSave = idb.records.get(gameKey);
    const oldRing = idb.records.get(ringKey);
    const physical = deferred<LocalResumeInstall>();
    const late = deferred<void>();
    const lost = vi.fn();
    const off = onEngineLost(lost);
    const tracked = vi.spyOn(telemetry, "trackEvent");
    const before = binding.position!;
    const advanced = pair(4, binding.installation);
    const oldLog = {
      seq: 0, turn: advanced.state.turn_number, phase: advanced.state.phase, category: "State" as const,
      segments: [{ type: "Text" as const, value: "Expired action" }],
    };
    const receipt: Extract<LocalMutationResult, { kind: "completed" }> = {
      kind: "completed", before, after: advanced.localPosition!,
      pair: { kind: "read", snapshot: advanced },
      checkpoint: { state: { state: a.state }, scope: before.scope!, undoWindow: 0 },
      outcome: { status: "applied", result: {
        events: [{ type: "LifeChanged", data: { player_id: 0, amount: 1, new_total: { total: 21 } } }],
        log_entries: [oldLog],
      } },
    };
    const posted = vi.fn();
    const settled = vi.fn();
    vi.mocked(adapter.mutateLocal!).mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      posted();
      if (ordering === "late physical settlement") await late.promise;
      admission.settled(receipt);
      settled();
      return receipt;
    });
    const mutation = submitLocalMutation(binding, { kind: "action", actor: 0, action: { type: "PassPriority" } });
    if (ordering === "already settled") await mutation;
    adapter.getSnapshot.mockClear();
    vi.useFakeTimers();
    let restoring: Promise<unknown> | undefined;
    try {
      resume.mockReturnValueOnce(physical.promise);
      restoring = attemptStateRehydrate(binding);
      const sentClaim = currentEngineClaim();
      expect(getLocalGameBinding()).toBeUndefined();
      expect(posted).toHaveBeenCalledOnce();
      if (ordering === "already settled") {
        requestLocalMutationPublication(binding, receipt);
        expect(binding.forward).toBeDefined();
        expect(settled).toHaveBeenCalledOnce();
      } else expect(settled).not.toHaveBeenCalled();
      expect(adapter.getSnapshot).not.toHaveBeenCalled();
      await routePanic("submitAction-panic", "first captured diagnostic", binding, sentClaim);
      await routePanic("contest-panic", "second captured diagnostic", binding, sentClaim);
      await vi.advanceTimersByTimeAsync(RECOVERY_DEADLINE_MS);
      await expect(restoring).resolves.toEqual({ kind: "failed" });
      expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "submitAction-panic", panic: "first captured diagnostic" });
      expect(tracked).toHaveBeenCalledExactlyOnceWith("engine_panic", expect.objectContaining({
        fatal: true, reason: "submitAction-panic", panic: "first captured diagnostic",
      }));
      physical.resolve({ kind: "current", snapshot: advanced });
      late.resolve();
      await expect(mutation).resolves.toBe(receipt);
      await vi.advanceTimersByTimeAsync(0);
      expect(settled).toHaveBeenCalledOnce();
      expect(useGameStore.getState().gameState).toBe(a.state);
      expect(lost).toHaveBeenCalledOnce();
      expect(binding.forward).toBeUndefined();
      expect(adapter.getSnapshot).not.toHaveBeenCalled();
      expect(isEngineRecovering(useGameStore.getState())).toBe(false);
      expect(getLocalGameBinding()).toBeUndefined();
      expect(binding.delivery).toEqual([]);
      const writes = vi.mocked(idbSet).mock.calls.length;
      const expired = { ...advanced, seq: nextSnapshotSeq() };
      const cut = useGameStore.getState();
      expect(cut.commitEngineSnapshot(expired)).toBe(false);
      expect(cut.commitEngineSnapshot({ ...expired, localPosition: undefined })).toBe(false);
      expect(useGameStore.getState()).toBe(cut);
      expect(idb.records.get(gameKey)).toBe(oldSave);
      expect(idb.records.get(ringKey)).toBe(oldRing);
      expect(idbSet).toHaveBeenCalledTimes(writes);

      adapter.restoreState.mockRejectedValueOnce(new Error("invalid import"));
      await expect(restoreGameState(a.state, { source: "external" })).resolves.toBe("invalid import");
      expect(getLocalGameBinding()).toBeUndefined();
      expect(useGameStore.getState().commitEngineSnapshot({ ...advanced, seq: nextSnapshotSeq() })).toBe(false);

      const next = pair(6, "verified-same-adapter");
      resume.mockResolvedValueOnce(installed(next));
      // This synthetic resume has no eligible game-one checkpoints. Leave
      // the old ring for the negative assertions above, then start afresh.
      idb.records.delete(ringKey);
      vi.mocked(idbSet).mockImplementationOnce(async (key, value) => { idb.records.set(String(key), value); });
      await expect(useGameStore.getState().resumeGame("owned-game", adapter, { state: next.state })).resolves.toBe("installed");
      const successor = getLocalGameBinding()!;
      expect(successor.installation).toBe(next.localPosition?.installation);
      expect(successor.adapter).toBe(adapter);
      const newest = pair(7, successor.installation);
      const fresh: typeof receipt = {
        ...receipt, before: next.localPosition!, after: newest.localPosition!,
        pair: { kind: "read", snapshot: newest },
        checkpoint: { state: { state: next.state }, scope: next.localPosition!.scope!, undoWindow: 0 },
        outcome: { status: "applied", result: {
          events: [{ type: "LifeChanged", data: { player_id: 1, amount: -1, new_total: { total: 19 } } }],
          log_entries: [{
            ...oldLog, turn: newest.state.turn_number, segments: [{ type: "Text", value: "Verified successor" }],
          }],
        } },
      };
      vi.mocked(adapter.mutateLocal!).mockImplementationOnce(async (_request, admission) => {
        admission.posted();
        admission.settled(fresh);
        return fresh;
      });
      adapter.captureLocalCheckpoint.mockResolvedValueOnce({
        kind: "captured", context: newest.localPosition!, state: { state: newest.state },
      });
      vi.mocked(idbSet).mockImplementationOnce(async (key, value) => { idb.records.set(String(key), value); });
      const playing = dispatchAction({ type: "PassPriority" });
      await vi.runOnlyPendingTimersAsync();
      await playing;
      await vi.advanceTimersByTimeAsync(0);
      const live = useGameStore.getState();
      expect(live.localPosition).toBe(newest.localPosition);
      expect(live.stateHistory).toHaveLength(1);
      expect(live.eventHistory).toEqual([{ type: "LifeChanged", data: { player_id: 1, amount: -1, new_total: { total: 19 } } }]);
      expect(live.logHistory[0].segments).toEqual([{ type: "Text", value: "Verified successor" }]);
      expect(idb.records.get(gameKey)).toEqual({ state: newest.state });
      if (receipt.outcome.status !== "applied") throw new Error("Expected old sidecars");
      const oldPublish = { ...advanced, seq: nextSnapshotSeq() };
      expect(oldPublish.seq).toBeGreaterThan(live.lastCommittedSeq);
      expect(live.commitEngineSnapshot(oldPublish, {
        events: receipt.outcome.result.events, logEntries: receipt.outcome.result.log_entries,
        undoCheckpoint: receipt.checkpoint,
      })).toBe(false);
      expect(useGameStore.getState()).toBe(live);
      expect(idb.records.get(gameKey)).toEqual({ state: newest.state });
      expect(idb.records.get(ringKey)).toBeUndefined();
      expect(idbSet).toHaveBeenCalledTimes(writes + 2);
    } finally {
      late.resolve();
      physical.resolve({ kind: "current", snapshot: advanced });
      await Promise.allSettled([mutation, restoring]);
      tracked.mockRestore();
      off();
      vi.useRealTimers();
    }
  });

  it("quarantines a physically returned ordinal that disagrees with its trusted seed", async () => {
    const { a, binding, resume } = await setup();
    const wrong = pair(a.state.turn_number, "wrong-ordinal");
    wrong.localPosition = { ...wrong.localPosition!, gameNumber: binding.lastVerifiedGameNumber + 1 };
    resume.mockResolvedValueOnce(installed(wrong));
    const saves = vi.mocked(idbSet).mock.calls.length;
    await expect(attemptStateRehydrate(binding)).resolves.toEqual({ kind: "failed" });
    expect(useGameStore.getState().gameState).toBe(a.state);
    expect(getLocalGameBinding()).toBeUndefined();
    expect(vi.mocked(idbSet)).toHaveBeenCalledTimes(saves);
  });

  it("recovers the matching game from the ring after one lock refusal", async () => {
    const { binding, resume } = await setup();
    binding.trusted = undefined;
    const restored = pair(2, "ring-recovery");
    const gameId = "owned-game";
    // This case exercises confirmed primary absence after the retry.
    idb.records.delete(GAME_KEY_PREFIX + gameId);
    const ring = [restored.state, { ...restored.state, game_number: binding.lastVerifiedGameNumber + 1 }];
    checkpoints(gameId, ring);
    resume.mockResolvedValueOnce({ kind: "failed" }).mockResolvedValueOnce(installed(restored, false));
    const request = refuseFirstRead();
    try {
      expect(await attemptStateRehydrate(binding)).toMatchObject({ kind: "installed" });
      expect(request.mock.calls.slice(0, 2).map(([key]) => key)).toEqual([GAME_KEY_PREFIX + gameId, GAME_KEY_PREFIX + gameId]);
      expect(resume.mock.calls[2][0]).toEqual(restored.state);
      expect(useGameStore.getState().gameState).toBe(restored.state);
    } finally {
      vi.unstubAllGlobals();
      idb.records.delete(GAME_CHECKPOINTS_PREFIX + gameId);
    }
  });

  it("retries the owned save instead of installing an older ring entry", async () => {
    const { binding, resume } = await setup();
    binding.trusted = undefined;
    const current = pair(3, "current-recovery");
    save("owned-game", current.state);
    checkpoints("owned-game", [pair(2, "older").state]);
    resume.mockResolvedValueOnce({ kind: "failed" }).mockResolvedValueOnce(installed(current, false));
    refuseFirstRead();
    try {
      expect(await attemptStateRehydrate(binding)).toMatchObject({ kind: "installed" });
      expect(resume.mock.calls[2][0]).toEqual(current.state);
    } finally {
      vi.unstubAllGlobals();
      idb.records.delete(GAME_KEY_PREFIX + "owned-game");
      idb.records.delete(GAME_CHECKPOINTS_PREFIX + "owned-game");
    }
  });

  it("uses already bound trusted bytes and reports an exact ordinary retry position only after installation", async () => {
    const { a, binding, resume } = await setup();
    const recovered = pair(3, "restored-A");
    resume.mockResolvedValueOnce(installed(recovered));
    const outcome = await attemptStateRehydrate(binding);
    expect(outcome).toMatchObject({ kind: "installed", retryProof: { newPosition: recovered.localPosition } });
    expect(resume.mock.calls[1][0]).toEqual({ state: a.state });
    expect(useGameStore.getState().gameSessionGeneration).not.toBe(binding.generation);
    expect(useGameStore.getState().gameState).toBe(recovered.state);
    expect(getLocalGameBinding()?.installation).toBe("restored-A");
  });

  it("keeps a live owned position on a healthy recovery read", async () => {
    const { a, binding, resume } = await setup();
    const healthy = pair(a.state.turn_number, "installed-A");
    resume.mockResolvedValueOnce({ kind: "current", snapshot: healthy });
    await expect(attemptStateRehydrate(binding)).resolves.toMatchObject({ kind: "current" });
    expect(getLocalGameBinding()).toBe(binding);
    expect(useGameStore.getState().gameSessionGeneration).toBe(binding.generation);
  });

  it("does not substitute older or viewer state when the latest position has no trusted capture", async () => {
    const { binding, resume } = await setup();
    binding.trusted = undefined;
    resume.mockResolvedValueOnce({ kind: "failed" });
    const writes = vi.mocked(idbSet).mock.calls.length;
    const lost = vi.fn();
    const unsubscribe = onEngineLost(lost);
    try {
      await routePanic("current-loss", "panic", binding);
      expect(resume.mock.calls[1][0]).toBeNull();
      expect(vi.mocked(idbSet).mock.calls.length).toBe(writes);
      expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "current-loss", panic: "panic" });
    } finally {
      unsubscribe();
    }
  });
});
