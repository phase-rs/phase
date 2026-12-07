import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  AdapterError,
  AdapterErrorCode,
  nextSnapshotSeq,
  type EngineAdapter,
  type EngineSnapshot,
  type GameAction,
  type GameEvent,
  type GameState,
  type LegalActionsResult,
  type RestoredGameStateResult,
  type SubmitResult,
} from "../../adapter/types";
import { GAME_KEY_PREFIX } from "../../constants/storage";
import { claimEngine, currentEngineClaim, isEngineRecovering } from "../../stores/engineRecoveryGate";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { RECOVERY_DEADLINE_MS, attemptStateRehydrate, onEngineLost, onNonFatalPanic, releaseEngineOnLeave, routePanic } from "../engineRecovery";
import { dispatchAction, dispatchInteraction, processRemoteUpdate, restoreGameState } from "../dispatch";
import { WATCHDOG_ARM_DELAY_MS, createStaleStateWatchdog, resyncFromAdapter } from "../staleStateWatchdog";

const telemetry = vi.hoisted(() => ({ trackEvent: vi.fn() }));
vi.mock("../../services/telemetry", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/telemetry")>()),
  trackEvent: telemetry.trackEvent,
}));

const idb = vi.hoisted(() => ({
  records: new Map<string, unknown>(),
  /** While set, the first read waits for it: holds a recovery inside its save read. */
  hold: null as Promise<void> | null,
  reads: 0,
}));

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn(async (key: string) => {
    idb.reads += 1;
    if (idb.hold) {
      const hold = idb.hold;
      idb.hold = null;
      await hold;
    }
    return idb.records.get(key);
  }),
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
const pass: GameAction = { type: "PassPriority" };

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

function board(turn: number): GameState {
  return buildGameState({ waiting_for: PRIORITY, turn_number: turn });
}

function seat(adapter: EngineAdapter, gameId: string, screen: GameState, generation = 1) {
  useGameStore.setState({
    adapter,
    gameMode: "local",
    gameState: screen,
    waitingFor: PRIORITY,
    gameId,
    gameSessionGeneration: generation,
  });
}

beforeEach(() => {
  vi.clearAllMocks();
  idb.records.clear();
  idb.hold = null;
  idb.reads = 0;
  useGameStore.getState().reset();
  usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
  useUiStore.setState({ showTurnBanner: false });
  usePreferencesStore.setState({ priorityPassingMode: "Standard" });
});

afterEach(() => {
  idb.hold = null;
});

describe("a recovery that lost the engine writes nothing to the game that replaced it", () => {
  it("does not restore the old save over a game whose setup began while the save was read", async () => {
    save("old", board(3));
    const setup = deferred<{ events: never[] }>();
    // One worker serves both games, so the adapter is the same object.
    const adapter = buildEngineAdapterMock(board(1), {
      initializeGame: vi.fn(() => setup.promise),
    });
    seat(adapter, "old", board(5));
    const hold = deferred<void>();
    idb.hold = hold.promise;

    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(idb.reads).toBeGreaterThan(0));
    const init = useGameStore.getState().initGame(
      "new", adapter, {} as never, {} as never, 2, undefined as never,
    );
    await vi.waitFor(() => expect(adapter.initializeGame).toHaveBeenCalledOnce());
    hold.resolve();
    await recovery;

    // The old game must not have been written into the worker, before or
    // after the new game publishes its first snapshot.
    expect(adapter.restoreState).not.toHaveBeenCalled();
    setup.resolve({ events: [] });
    await init;
    expect(adapter.restoreState).not.toHaveBeenCalled();
    expect(useGameStore.getState().gameId).toBe("new");
    expect(useGameStore.getState().gameState?.turn_number).toBe(1);
  });

  it("does not restore the old save over an explicit checkpoint restore that ran meanwhile", async () => {
    save("old", board(3));
    const checkpoint = board(7);
    const adapter = buildEngineAdapterMock(checkpoint);
    seat(adapter, "old", board(5));
    const hold = deferred<void>();
    idb.hold = hold.promise;

    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(idb.reads).toBeGreaterThan(0));
    // The debug panel's restore keeps the game session generation.
    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();
    hold.resolve();
    await recovery;

    expect(adapter.restoreState).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledWith(checkpoint);
    expect(useGameStore.getState().gameState?.turn_number).toBe(7);
  });

  it("does not resume the old game's automation once its engine was taken over mid-preferences", async () => {
    save("old", board(3));
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    const sending = deferred<SubmitResult>();
    const resume = vi.fn(async () => ({
      snapshot: { state: board(3), legalResult: LEGAL, seq: nextSnapshotSeq() },
      presentation: NOOP_PRESENTATION,
    }));
    const adapter = buildEngineAdapterMock(board(3), {
      submitAction: vi.fn(() => sending.promise),
      resumeRestoredGameState: resume,
    });
    seat(adapter, "old", board(5));

    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.submitAction).toHaveBeenCalledOnce());
    claimEngine();
    sending.resolve({ events: [] });
    await recovery;

    expect(resume).not.toHaveBeenCalled();
  });
});

describe("recovery installs the mode the engine must hold", () => {
  it("tells the engine Full Control before a restored Resolve All session resumes", async () => {
    save("full", board(3));
    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    const order: string[] = [];
    const adapter = buildEngineAdapterMock(board(3), {
      submitAction: vi.fn(async (action: GameAction) => {
        order.push(action.type === "SetPriorityPassingMode" ? `mode:${action.data.mode}` : action.type);
        return { events: [] };
      }),
      resumeRestoredGameState: vi.fn(async () => {
        order.push("resume");
        return {
          snapshot: { state: board(3), legalResult: LEGAL, seq: nextSnapshotSeq() },
          presentation: NOOP_PRESENTATION,
        };
      }),
    });
    seat(adapter, "full", board(5));

    await expect(attemptStateRehydrate()).resolves.toBe(true);

    // The saved preference is Standard, which would strip Full Control.
    expect(order).toEqual(["mode:FullControl", "resume"]);
  });
});

describe("nothing publishes a board while a recovery restores the save", () => {
  /** A recovery held inside `restoreState`, begun after the caller's work was in flight. */
  async function holdRecovery(adapter: EngineAdapter) {
    save("held", board(3));
    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledOnce());
    // Wrapped: an async function would otherwise wait for the recovery itself.
    return { recovery };
  }

  it("lets an animated dispatch that finishes meanwhile commit nothing", async () => {
    const submitting = deferred<SubmitResult>();
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(board(9), {
      submitAction: vi.fn(() => submitting.promise),
      restoreState: vi.fn(() => restoring.promise),
    });
    seat(adapter, "held", board(5));
    const click = dispatchAction(pass, 0);
    await vi.waitFor(() => expect(adapter.submitAction).toHaveBeenCalledOnce());
    const { recovery } = await holdRecovery(adapter);

    submitting.resolve({ events: [] });
    await click;

    expect(useGameStore.getState().gameState?.turn_number).toBe(5);
    restoring.resolve();
    await recovery;
  });

  it("lets an interaction response that arrives meanwhile commit nothing", async () => {
    const submitting = deferred<SubmitResult>();
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(board(9), {
      restoreState: vi.fn(() => restoring.promise),
    });
    Object.assign(adapter, { submitInteraction: vi.fn(() => submitting.promise) });
    seat(adapter, "held", board(5));
    const response = dispatchInteraction({} as never);
    await vi.waitFor(() => expect(adapter.submitInteraction).toHaveBeenCalledOnce());
    const { recovery } = await holdRecovery(adapter);

    submitting.resolve({ events: [] });

    await expect(response).resolves.toEqual({ status: "stale" });
    expect(useGameStore.getState().gameState?.turn_number).toBe(5);
    restoring.resolve();
    await recovery;
  });

  it("keeps the stale-screen watchdog from re-committing the adapter's board", async () => {
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(board(9), {
      restoreState: vi.fn(() => restoring.promise),
    });
    seat(adapter, "held", board(5));
    const { recovery } = await holdRecovery(adapter);

    // The AI started this recovery, so the dispatch pipeline is idle.
    vi.useFakeTimers();
    const watchdog = createStaleStateWatchdog();
    try {
      watchdog.start();
      await vi.advanceTimersByTimeAsync(WATCHDOG_ARM_DELAY_MS + 1);
      expect(useGameStore.getState().gameState?.turn_number).toBe(5);
    } finally {
      watchdog.stop();
      vi.useRealTimers();
    }
    restoring.resolve();
    await recovery;
  });

  it("keeps a delivery-failure resync from re-committing the adapter's board", async () => {
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(board(9), {
      restoreState: vi.fn(() => restoring.promise),
    });
    seat(adapter, "held", board(5));
    const { recovery } = await holdRecovery(adapter);

    await resyncFromAdapter("test");

    expect(useGameStore.getState().gameState?.turn_number).toBe(5);
    restoring.resolve();
    await recovery;
  });

  it("shows no turn banner for a turn checkpoint that finishes meanwhile", async () => {
    const capturing = deferred<void>();
    const restoring = deferred<void>();
    const adapter = buildEngineAdapterMock(board(5), {
      submitAction: vi.fn(async () => ({
        events: [{ type: "TurnStarted", data: { player_id: 0, turn_number: 6 } }],
      } as unknown as SubmitResult)),
      exportPersistenceState: vi.fn(async () => {
        await capturing.promise;
        return JSON.stringify(board(5));
      }),
      restoreState: vi.fn(() => restoring.promise),
    });
    seat(adapter, "held", board(5));
    const click = dispatchAction(pass, 0);
    await vi.waitFor(() => expect(adapter.getSnapshot).toHaveBeenCalled());
    const { recovery } = await holdRecovery(adapter);

    capturing.resolve();
    await click;

    expect(useUiStore.getState().showTurnBanner).toBe(false);
    restoring.resolve();
    await recovery;
  });
});

describe("a choice that finds the engine lost goes to recovery", () => {
  const lost = () => new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", true);

  it("restores the save for a lost interaction response and never replays it", async () => {
    const trusted = board(3);
    save("choice", trusted);
    const submitInteraction = vi.fn().mockRejectedValue(lost());
    const adapter = buildEngineAdapterMock(trusted);
    Object.assign(adapter, { submitInteraction });
    seat(adapter, "choice", board(5), 40);

    await expect(dispatchInteraction({} as never)).resolves.toEqual({ status: "stale" });

    expect(submitInteraction).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledWith(trusted);
    expect(useGameStore.getState().gameSessionGeneration).not.toBe(40);
    expect(useGameStore.getState().gameState?.turn_number).toBe(3);
  });

  it("shows the reload prompt when the interaction's restore fails", async () => {
    const submitInteraction = vi.fn().mockRejectedValue(lost());
    const adapter = buildEngineAdapterMock(board(5));
    Object.assign(adapter, { submitInteraction });
    seat(adapter, "no-save", board(5));
    const reasons: string[] = [];
    const off = onEngineLost((event) => reasons.push(event.reason));

    await expect(dispatchInteraction({} as never)).resolves.toEqual({ status: "stale" });
    off();

    expect(adapter.restoreState).not.toHaveBeenCalled();
    expect(reasons).toEqual(["interaction"]);
  });

  it("restores the save for a lost direct store dispatch and never replays it", async () => {
    const trusted = board(3);
    save("mode", trusted);
    const submitAction = vi.fn<EngineAdapter["submitAction"]>().mockRejectedValue(lost());
    const adapter = buildEngineAdapterMock(trusted, { submitAction });
    seat(adapter, "mode", board(5), 50);

    await expect(useGameStore.getState().dispatch(pass)).resolves.toEqual([]);

    expect(submitAction).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledWith(trusted);
    expect(useGameStore.getState().gameSessionGeneration).not.toBe(50);
    expect(useGameStore.getState().gameState?.turn_number).toBe(3);
  });

  it("restores the save when the engine is lost between the submission and its snapshot", async () => {
    const trusted = board(3);
    save("snapshot", trusted);
    const submitAction = vi.fn<EngineAdapter["submitAction"]>().mockResolvedValue({ events: [] });
    let gone = true;
    const adapter = buildEngineAdapterMock(trusted, {
      submitAction,
      getSnapshot: vi.fn(async () => {
        if (gone) throw lost();
        return { state: trusted, legalResult: LEGAL, seq: nextSnapshotSeq() };
      }),
      restoreState: vi.fn(async () => {
        gone = false;
      }),
    });
    seat(adapter, "snapshot", board(5), 60);

    await expect(useGameStore.getState().dispatch(pass)).resolves.toEqual([]);

    expect(submitAction).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledWith(trusted);
    expect(useGameStore.getState().gameState?.turn_number).toBe(3);
  });

  it("shows the reload prompt when the direct dispatch's restore fails", async () => {
    const submitAction = vi.fn<EngineAdapter["submitAction"]>().mockRejectedValue(lost());
    const adapter = buildEngineAdapterMock(board(5), { submitAction });
    seat(adapter, "no-save", board(5));
    const reasons: string[] = [];
    const off = onEngineLost((event) => reasons.push(event.reason));

    await expect(useGameStore.getState().dispatch(pass)).resolves.toEqual([]);
    off();

    expect(reasons).toEqual(["dispatch"]);
  });
});

describe("a recovery overlapping a restore, an import or leaving the game", () => {
  const lost = () => new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", true);

  it("starts no recovery for a lost-state report that outlived a checkpoint restore", async () => {
    save("late", board(3));
    const checkpoint = board(7);
    let fail!: (err: unknown) => void;
    const adapter = buildEngineAdapterMock(checkpoint, {
      submitAction: vi.fn(() => new Promise<SubmitResult>((_, reject) => { fail = reject; })),
    });
    seat(adapter, "late", board(5));
    const dispatching = useGameStore.getState().dispatch(pass);
    await vi.waitFor(() => expect(adapter.submitAction).toHaveBeenCalledOnce());

    // The debug panel's restore keeps the adapter and the generation.
    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();
    // The held error finally comes back, after the restore.
    fail(lost());

    await expect(dispatching).resolves.toEqual([]);
    expect(adapter.restoreState).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledWith(checkpoint);
    expect(useGameStore.getState().gameState?.turn_number).toBe(7);
  });

  it("restores nothing for a panic probe that outlived a checkpoint restore", async () => {
    save("probe", board(3));
    const checkpoint = board(7);
    let failProbe!: (err: unknown) => void;
    let probes = 0;
    const adapter = buildEngineAdapterMock(checkpoint, {
      getSnapshot: vi.fn((): Promise<EngineSnapshot> => {
        if (++probes === 1) return new Promise((_, reject) => { failProbe = reject; });
        return Promise.resolve({ state: checkpoint, legalResult: LEGAL, seq: nextSnapshotSeq() });
      }),
    });
    seat(adapter, "probe", board(5));

    const panic = routePanic("submitAction-panic", "panic");
    await vi.waitFor(() => expect(adapter.getSnapshot).toHaveBeenCalledOnce());
    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();
    failProbe(lost());
    await panic;

    expect(adapter.restoreState).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledWith(checkpoint);
  });

  it("leaves the worker empty when a save read finishes after leaving the game", async () => {
    save("leaving", board(3));
    const adapter = buildEngineAdapterMock(board(3));
    const reset = vi.fn();
    seat(adapter, "leaving", board(5));
    const hold = deferred<void>();
    idb.hold = hold.promise;

    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(idb.reads).toBeGreaterThan(0));
    releaseEngineOnLeave({ resetGameState: reset });
    hold.resolve();
    await recovery;

    expect(reset).toHaveBeenCalledOnce();
    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("lets the first click after a checkpoint restore reach the worker while the abandoned save read is pending", async () => {
    save("marker", board(3));
    const checkpoint = board(7);
    const adapter = buildEngineAdapterMock(checkpoint);
    seat(adapter, "marker", board(5));
    const hold = deferred<void>();
    idb.hold = hold.promise;

    const abandoned = attemptStateRehydrate();
    await vi.waitFor(() => expect(idb.reads).toBeGreaterThan(0));
    expect(isEngineRecovering(useGameStore.getState())).toBe(true);
    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();

    await dispatchAction(pass, 0);
    expect(adapter.submitAction).toHaveBeenCalledOnce();

    hold.resolve();
    await abandoned;
  });

  it("does not let an abandoned recovery unblock dispatch while a newer one runs", async () => {
    save("marker2", board(3));
    const checkpoint = board(7);
    const restoring = deferred<void>();
    let restores = 0;
    const adapter = buildEngineAdapterMock(checkpoint, {
      restoreState: vi.fn(() => (++restores === 1 ? Promise.resolve() : restoring.promise)),
    });
    seat(adapter, "marker2", board(5));
    const hold = deferred<void>();
    idb.hold = hold.promise;

    const abandoned = attemptStateRehydrate();
    await vi.waitFor(() => expect(idb.reads).toBeGreaterThan(0));
    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();
    // The engine is lost again: a newer recovery owns the session.
    const newer = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledTimes(2));
    expect(isEngineRecovering(useGameStore.getState())).toBe(true);

    hold.resolve();
    await abandoned;

    expect(isEngineRecovering(useGameStore.getState())).toBe(true);
    await dispatchAction(pass, 0);
    expect(adapter.submitAction).not.toHaveBeenCalled();
    restoring.resolve();
    await newer;
  });

  it("restores the save when an import fails while a lost game's recovery was reading it", async () => {
    const trusted = board(3);
    save("import", trusted);
    let gone = true;
    let restores = 0;
    const adapter = buildEngineAdapterMock(trusted, {
      getSnapshot: vi.fn(async () => {
        if (gone) throw lost();
        return { state: trusted, legalResult: LEGAL, seq: nextSnapshotSeq() };
      }),
      restoreState: vi.fn(async () => {
        if (++restores === 1) throw new Error("not a game file");
        gone = false;
      }),
    });
    seat(adapter, "import", board(5), 90);
    const hold = deferred<void>();
    idb.hold = hold.promise;

    const abandoned = attemptStateRehydrate();
    await vi.waitFor(() => expect(idb.reads).toBeGreaterThan(0));
    await expect(restoreGameState(board(8), { preserveCheckpoints: true })).resolves.toBe("not a game file");
    hold.resolve();
    await abandoned;

    // The import's own error is reported, and the game is playable again.
    expect(adapter.restoreState).toHaveBeenCalledTimes(2);
    expect(adapter.restoreState).toHaveBeenLastCalledWith(trusted);
    expect(useGameStore.getState().gameState?.turn_number).toBe(3);
  });

  it("shows the reload prompt when an import fails and there is no save to restore", async () => {
    const adapter = buildEngineAdapterMock(board(3), {
      getSnapshot: vi.fn(async () => {
        throw lost();
      }),
      restoreState: vi.fn(async () => {
        throw new Error("not a game file");
      }),
    });
    seat(adapter, "no-save-import", board(5));
    const reasons: string[] = [];
    const off = onEngineLost((event) => reasons.push(event.reason));

    await expect(restoreGameState(board(8), { preserveCheckpoints: true })).resolves.toBe("not a game file");
    off();

    expect(reasons).toEqual(["restore"]);
  });
});

describe("a request, a takeover and a recovery that overlap", () => {
  const lost = () => new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", true);
  function controlled<T>() {
    let resolve!: (value: T) => void;
    let reject!: (reason: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  }
  const SENTINEL_EVENT = { type: "PriorityPassed", data: { player_id: 0 } } as unknown as GameEvent;

  /** Starts a recovery and holds it inside its save read. */
  async function holdRecovery(adapter: EngineAdapter, gameId: string) {
    save(gameId, board(3));
    seat(adapter, gameId, board(5));
    const hold = deferred<void>();
    idb.hold = hold.promise;
    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(idb.reads).toBeGreaterThan(0));
    return { recovery, release: hold.resolve };
  }

  it("publishes nothing from a direct dispatch that spans a checkpoint restore", async () => {
    const checkpoint = board(7);
    const result = deferred<SubmitResult>();
    const adapter = buildEngineAdapterMock(checkpoint, {
      submitAction: vi.fn(() => result.promise),
    });
    seat(adapter, "spans", board(5));
    const dispatching = useGameStore.getState().dispatch(pass);
    await vi.waitFor(() => expect(adapter.submitAction).toHaveBeenCalledOnce());

    // The debug panel's restore keeps the adapter and the generation.
    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();
    result.resolve({ events: [SENTINEL_EVENT] });

    await expect(dispatching).resolves.toEqual([]);
    const after = useGameStore.getState();
    expect(after.events).toEqual([]);
    expect(after.stateHistory).toEqual([]);
    expect(after.gameState?.turn_number).toBe(7);
  });

  it("drops a lost-state error from a direct dispatch whose session moved on, instead of throwing it", async () => {
    const failRead = controlled<EngineSnapshot>();
    let reads = 0;
    const adapter = buildEngineAdapterMock(board(5), {
      submitAction: vi.fn().mockResolvedValue({ events: [] }),
      getSnapshot: vi.fn(() => (++reads === 1 ? failRead.promise : Promise.resolve({
        state: board(5), legalResult: LEGAL, seq: nextSnapshotSeq(),
      }))),
    });
    seat(adapter, "moved", board(5), 130);
    const dispatching = useGameStore.getState().dispatch(pass);
    await vi.waitFor(() => expect(adapter.getSnapshot).toHaveBeenCalledOnce());

    useGameStore.setState({ gameSessionGeneration: 131 });
    failRead.reject(lost());
    await expect(dispatching).resolves.toEqual([]);
    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("ends a recovery that was reading its save when a saved game is loaded", async () => {
    const starting = deferred<void>();
    const adapter = buildEngineAdapterMock(board(9), { initialize: vi.fn(() => starting.promise) });
    const { recovery, release } = await holdRecovery(adapter, "resume-old");

    // The load has begun (and still waits for the engine) when the save read ends.
    const resuming = useGameStore.getState().resumeGame("resumed", adapter, board(9) as never);
    release();
    await recovery;
    expect(adapter.restoreState).not.toHaveBeenCalled();

    starting.resolve();
    await resuming;
    expect(adapter.restoreState).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledWith(board(9));
  });

  it("ends a recovery that was reading its save when a resumed server game is seeded", async () => {
    const starting = deferred<void>();
    const adapter = buildEngineAdapterMock(board(9), { initialize: vi.fn(() => starting.promise) });
    const { recovery, release } = await holdRecovery(adapter, "seed-old");

    const seeding = useGameStore.getState().resumeP2PHost("seeded", adapter);
    release();
    await recovery;
    starting.resolve();
    await seeding;

    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("takes the engine when the store is reset", () => {
    const before = currentEngineClaim();
    useGameStore.getState().reset();
    expect(currentEngineClaim()).toBeGreaterThan(before);
  });

  it("starts no recovery for an interaction response that outlived the start of a new game", async () => {
    save("old", board(3));
    const setup = deferred<{ events: never[] }>();
    const response = controlled<never>();
    const submitInteraction = vi.fn(() => response.promise);
    const adapter = buildEngineAdapterMock(board(1), {
      initializeGame: vi.fn(() => setup.promise),
    });
    Object.assign(adapter, { submitInteraction });
    seat(adapter, "old", board(5));

    const responding = dispatchInteraction({} as never);
    await vi.waitFor(() => expect(submitInteraction).toHaveBeenCalledOnce());
    const init = useGameStore.getState().initGame("new", adapter, {} as never, {} as never, 2, undefined as never);
    await vi.waitFor(() => expect(adapter.initializeGame).toHaveBeenCalledOnce());
    response.reject(lost());

    await expect(responding).resolves.toEqual({ status: "stale" });
    expect(adapter.restoreState).not.toHaveBeenCalled();
    setup.resolve({ events: [] });
    await init;
  });

  it("starts no recovery for a pipeline submission that outlived the start of a new game", async () => {
    save("old", board(3));
    const setup = deferred<{ events: never[] }>();
    let failSubmit!: (err: unknown) => void;
    const adapter = buildEngineAdapterMock(board(1), {
      initializeGame: vi.fn(() => setup.promise),
      submitAction: vi.fn(() => new Promise<SubmitResult>((_, reject) => { failSubmit = reject; })),
    });
    seat(adapter, "old", board(5));

    const submitting = dispatchAction(pass, 0);
    await vi.waitFor(() => expect(adapter.submitAction).toHaveBeenCalledOnce());
    const init = useGameStore.getState().initGame("new", adapter, {} as never, {} as never, 2, undefined as never);
    await vi.waitFor(() => expect(adapter.initializeGame).toHaveBeenCalledOnce());
    failSubmit(lost());
    await submitting.catch(() => undefined);

    expect(adapter.restoreState).not.toHaveBeenCalled();
    setup.resolve({ events: [] });
    await init;
  });

  it("starts nothing for a panic from a request sent before a takeover", async () => {
    const adapter = buildEngineAdapterMock(board(5));
    seat(adapter, "panic", board(5));
    const sent = currentEngineClaim();
    claimEngine();

    await routePanic("submitAction-panic", "boom", undefined, sent);

    expect(adapter.getSnapshot).not.toHaveBeenCalled();
    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("does not let a failed import restore the save over the import that replaced it", async () => {
    const trusted = board(3);
    save("two-imports", trusted);
    const firstFails = controlled<void>();
    let restores = 0;
    let reads = 0;
    const adapter = buildEngineAdapterMock(trusted, {
      restoreState: vi.fn(() => (++restores === 1 ? firstFails.promise : Promise.resolve())),
      getSnapshot: vi.fn(async () => {
        // The second import's own snapshot read succeeds; the first one's probe finds the engine lost.
        if (++reads === 1) return { state: board(8), legalResult: LEGAL, seq: nextSnapshotSeq() };
        throw lost();
      }),
    });
    seat(adapter, "two-imports", board(5));

    const first = restoreGameState(board(7), { preserveCheckpoints: true });
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledOnce());
    await expect(restoreGameState(board(8), { preserveCheckpoints: true })).resolves.toBeNull();
    // The first import fails only now.
    firstFails.reject(new Error("not a game file"));
    await expect(first).resolves.toBe("not a game file");

    expect(adapter.restoreState).toHaveBeenCalledTimes(2);
  });

  it("finishes quietly when its recovery was replaced by a checkpoint restore before the limit", async () => {
    vi.useFakeTimers();
    try {
      save("overtaken", board(3));
      const checkpoint = board(7);
      const adapter = buildEngineAdapterMock(checkpoint);
      seat(adapter, "overtaken", board(5));
      const hold = deferred<void>();
      idb.hold = hold.promise;
      const reasons: string[] = [];
      const off = onEngineLost((event) => reasons.push(event.reason));

      const recovery = attemptStateRehydrate();
      await vi.advanceTimersByTimeAsync(10);
      await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();
      await vi.advanceTimersByTimeAsync(RECOVERY_DEADLINE_MS);
      off();

      // Nothing to report: the game the recovery belonged to was replaced.
      await expect(recovery).resolves.toBe(true);
      expect(reasons).toEqual([]);
      hold.resolve();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows no recovery message and records no panic outcome for a panic recovery a restore overtook", async () => {
    save("panic-overtaken", board(3));
    const checkpoint = board(7);
    let probes = 0;
    const adapter = buildEngineAdapterMock(checkpoint, {
      getSnapshot: vi.fn(async () => {
        if (++probes === 1) throw lost();
        return { state: checkpoint, legalResult: LEGAL, seq: nextSnapshotSeq() };
      }),
    });
    seat(adapter, "panic-overtaken", board(5));
    const hold = deferred<void>();
    idb.hold = hold.promise;
    const messages: string[] = [];
    const offFatal = onEngineLost((event) => messages.push(`lost:${event.reason}`));
    const offSoft = onNonFatalPanic((event) => messages.push(`recovered:${event.reason}`));
    telemetry.trackEvent.mockClear();

    const panic = routePanic("submitAction-panic", "boom");
    await vi.waitFor(() => expect(idb.reads).toBeGreaterThan(0));
    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();
    hold.resolve();
    await panic;
    offFatal();
    offSoft();

    expect(messages).toEqual([]);
    expect(telemetry.trackEvent).not.toHaveBeenCalledWith("engine_panic", expect.anything());
  });

  it("reports nothing when a panic recovery fails after a restore overtook it", async () => {
    save("panic-overtaken-failed", board(3));
    const checkpoint = board(7);
    let probes = 0;
    let failResume!: (error: Error) => void;
    const resume = vi.fn(() => new Promise<never>((_, reject) => { failResume = reject; }));
    const adapter = buildEngineAdapterMock(checkpoint, {
      getSnapshot: vi.fn(async () => {
        if (++probes === 1) throw lost();
        return { state: checkpoint, legalResult: LEGAL, seq: nextSnapshotSeq() };
      }),
      resumeRestoredGameState: resume,
    });
    seat(adapter, "panic-overtaken-failed", board(5));
    const messages: string[] = [];
    const offFatal = onEngineLost((event) => messages.push(`lost:${event.reason}`));
    const offSoft = onNonFatalPanic((event) => messages.push(`recovered:${event.reason}`));
    telemetry.trackEvent.mockClear();

    const panic = routePanic("submitAction-panic", "boom");
    await vi.waitFor(() => expect(resume).toHaveBeenCalledOnce());
    const restored = restoreGameState(checkpoint, { preserveCheckpoints: true });
    failResume(new Error("resume failed"));
    await expect(restored).resolves.toBeNull();
    await panic;
    offFatal();
    offSoft();

    expect(messages).toEqual([]);
    expect(telemetry.trackEvent).not.toHaveBeenCalledWith("engine_panic", expect.anything());
    expect(useGameStore.getState().gameState?.turn_number).toBe(7);
  });

  it("still reports a panic whose recovery gave up at its time limit, with the panic text", async () => {
    vi.useFakeTimers();
    try {
      save("panic-hung", board(3));
      let probes = 0;
      const adapter = buildEngineAdapterMock(board(3), {
        getSnapshot: vi.fn(async () => {
          if (++probes === 1) throw lost();
          return { state: board(3), legalResult: LEGAL, seq: nextSnapshotSeq() };
        }),
        restoreState: vi.fn(() => new Promise<void>(() => undefined)),
      });
      seat(adapter, "panic-hung", board(5));
      const messages: string[] = [];
      const off = onEngineLost((event) => messages.push(`${event.reason}:${event.panic ?? ""}`));
      telemetry.trackEvent.mockClear();

      const panic = routePanic("submitAction-panic", "boom");
      await vi.advanceTimersByTimeAsync(RECOVERY_DEADLINE_MS + 10);
      await panic;
      off();

      expect(messages).toContain("submitAction-panic:boom");
      expect(telemetry.trackEvent).toHaveBeenCalledWith("engine_panic", expect.objectContaining({ fatal: true }));
    } finally {
      vi.useRealTimers();
    }
  });

  it("still reports a panic whose recovery completed", async () => {
    save("panic-done", board(3));
    let probes = 0;
    const adapter = buildEngineAdapterMock(board(3), {
      getSnapshot: vi.fn(async () => {
        if (++probes === 1) throw lost();
        return { state: board(3), legalResult: LEGAL, seq: nextSnapshotSeq() };
      }),
    });
    seat(adapter, "panic-done", board(5));
    const messages: string[] = [];
    const offSoft = onNonFatalPanic((event) => messages.push(`recovered:${event.reason}`));
    telemetry.trackEvent.mockClear();

    await routePanic("submitAction-panic", "boom");
    offSoft();

    expect(messages).toEqual(["recovered:submitAction-panic"]);
    expect(telemetry.trackEvent).toHaveBeenCalledWith("engine_panic", expect.objectContaining({ fatal: false }));
  });

  it("publishes no queued remote update while a recovery restores a save", async () => {
    const adapter = buildEngineAdapterMock(board(5));
    seat(adapter, "remote", board(5));
    useGameStore.setState({ engineRecoverySession: 1, engineRecoveryClaim: currentEngineClaim() });

    await processRemoteUpdate({ state: board(9), legalResult: LEGAL, seq: nextSnapshotSeq() }, [SENTINEL_EVENT]);

    expect(useGameStore.getState().gameState?.turn_number).toBe(5);
    expect(useGameStore.getState().events).toEqual([]);
  });

  it("gives up a recovery that never settles and shows the reload prompt", async () => {
    vi.useFakeTimers();
    try {
      save("hung", board(3));
      const adapter = buildEngineAdapterMock(board(3), {
        restoreState: vi.fn(() => new Promise<void>(() => undefined)),
      });
      seat(adapter, "hung", board(5));

      const reasons: string[] = [];
      const off = onEngineLost((event) => reasons.push(event.reason));
      const recovery = attemptStateRehydrate();
      await vi.advanceTimersByTimeAsync(10);
      expect(isEngineRecovering(useGameStore.getState())).toBe(true);
      await vi.advanceTimersByTimeAsync(RECOVERY_DEADLINE_MS);
      off();

      await expect(recovery).resolves.toBe(false);
      expect(isEngineRecovering(useGameStore.getState())).toBe(false);
      expect(reasons).toEqual(["recovery-timeout"]);
    } finally {
      vi.useRealTimers();
    }
  });
});
