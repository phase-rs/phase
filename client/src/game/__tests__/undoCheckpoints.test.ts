import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameState, SubmitResult } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { buildGameState, buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction, dispatchActionWithOutcome, isDispatchIdle, undoLastAction } from "../dispatch";
import { clearPromptOverlayState } from "../sessionCleanup";

// Scryfall Oracle: Ob Nixilis, the Fallen (154104b7-4125-4276-8bc7-9a6edfe48cb9).
const printedText = "Landfall — Whenever a land you control enters, you may have target player lose 3 life. If you do, put three +1/+1 counters on Ob Nixilis.";
const source = gameObjectFactory.creature(3, 3).legendary().onBattlefield()
  .named("Ob Nixilis, the Fallen").withId(100).build();
const checkpointState = gameStateFactory.withPlayers(0, 1).withObjects(source).onTurn(2).priority(0).build();
const choiceState = gameStateFactory.withPlayers(0, 1).withObjects(source).onTurn(2)
  .optionalEffectChoice({ player: 0, source_id: source.id, description: printedText }).build();

function deferred<T>() {
  // The client's ES2020 library predates Promise.withResolvers.
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

async function flushDispatchContinuations() {
  // Drain the fulfilled submit/snapshot chain up to the still-pending checkpoint.
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

afterEach(() => {
  abandonPendingDispatches();
  vi.restoreAllMocks();
});

/**
 * Undo checkpoints must be engine-authored trusted envelopes captured before
 * the action submits. Rendered screen states are viewer projections
 * (`wire_projection`) that the restore ingress fails closed on, so pushing
 * them made every undo reject silently while the button stayed up.
 */
describe("undo checkpoints", () => {
  function seedStore(state: GameState, adapter: EngineAdapter, aiSeatIds: number[] = []) {
    useGameStore.setState({
      adapter,
      gameState: state,
      gameMode: "ai",
      aiSeatIds,
      stateHistory: [],
      waitingFor: null,
    });
  }

  it("human undoable dispatch pushes the trusted pre-action envelope", async () => {
    const state = buildGameState({ turn_number: 1, stack: [] });
    const envelope = { state, precast_shortcut_runtime: null };
    const exportPersistenceState = vi.fn().mockResolvedValue(JSON.stringify(envelope));
    const adapter = buildEngineAdapterMock(state, { exportPersistenceState });
    seedStore(state, adapter);

    await dispatchAction({ type: "PassPriority" }, 0);

    expect(exportPersistenceState).toHaveBeenCalledOnce();
    expect(exportPersistenceState.mock.invocationCallOrder[0]).toBeLessThan(
      adapter.submitAction.mock.invocationCallOrder[0],
    );
    expect(useGameStore.getState().stateHistory).toEqual([{ state: envelope, logSeq: 0 }]);
  });

  it("AI-seat dispatch pushes no checkpoint but still applies", async () => {
    const state = buildGameState({ turn_number: 1, stack: [] });
    const exportPersistenceState = vi.fn().mockResolvedValue("{}");
    const adapter = buildEngineAdapterMock(state, { exportPersistenceState });
    seedStore(state, adapter, [1]);

    await dispatchAction({ type: "PassPriority" }, 1);

    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(exportPersistenceState).not.toHaveBeenCalled();
    expect(useGameStore.getState().stateHistory).toHaveLength(0);
  });

  it("automated pass pushes no checkpoint but still applies", async () => {
    const state = buildGameState({ turn_number: 1, stack: [] });
    const exportPersistenceState = vi.fn().mockResolvedValue("{}");
    const adapter = buildEngineAdapterMock(state, { exportPersistenceState });
    seedStore(state, adapter);

    await dispatchAction({ type: "PassPriority" }, 0, { automated: true });

    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(exportPersistenceState).not.toHaveBeenCalled();
    expect(useGameStore.getState().stateHistory).toHaveLength(0);
  });

  it("missing trusted export degrades to no checkpoint without failing the action", async () => {
    const state = buildGameState({ turn_number: 1, stack: [] });
    const adapter = buildEngineAdapterMock(state);
    seedStore(state, adapter);

    await dispatchAction({ type: "PassPriority" }, 0);

    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(useGameStore.getState().stateHistory).toHaveLength(0);
    expect(useGameStore.getState().gameState).toBe(state);
  });
  it("reports undo for queued and in-flight dispatches without resurrecting their checkpoints", async () => {
    const state = checkpointState;
    const previous = gameStateFactory.withPlayers(0, 1).withObjects(source).onTurn(1).priority(0).build();
    const envelope = { state: previous, precast_shortcut_runtime: null };
    let release!: (result: SubmitResult) => void;
    const gate = new Promise<SubmitResult>((resolve) => { release = resolve; });
    const adapter = buildEngineAdapterMock(previous, {
      submitAction: vi.fn(() => gate),
      exportPersistenceState: vi.fn().mockResolvedValue(JSON.stringify({ state, precast_shortcut_runtime: null })),
    });
    seedStore(state, adapter);
    useGameStore.setState({
      gameId: null, pendingUndoId: null, lastCommittedSeq: 0,
      stateHistory: [{ state: envelope, logSeq: 0 }], logHistory: [], nextLogSeq: 0,
    });
    const settlements: string[] = [];
    const inFlight = dispatchActionWithOutcome({ type: "PassPriority" }, 0)
      .then((outcome) => { settlements.push("in-flight"); return outcome; });
    const queued = dispatchActionWithOutcome({ type: "SetPhaseStops", data: { stops: [] } }, 0)
      .then((outcome) => { settlements.push("queued"); return outcome; });
    await undoLastAction();
    const restoredSeq = useGameStore.getState().lastCommittedSeq;
    await expect(queued).resolves.toEqual({ status: "superseded", cause: "undo" });
    await expect(inFlight).resolves.toEqual({ status: "superseded", cause: "undo" });
    expect(settlements).toEqual(["queued", "in-flight"]);
    release({ events: [] });
    await flushDispatchContinuations();
    await expect(inFlight).resolves.toEqual({ status: "superseded", cause: "undo" });
    expect(settlements).toEqual(["queued", "in-flight"]);
    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledExactlyOnceWith(envelope);
    expect(useGameStore.getState().gameState).toBe(previous);
    expect(useGameStore.getState().lastCommittedSeq).toBe(restoredSeq);
    expect(useGameStore.getState().stateHistory).toEqual([]);
    expect(isDispatchIdle()).toBe(true);
  });

  describe.each(["abandoned", "undo"] as const)("%s during checkpoint capture", (cause) => {
    it.each(["resolve", "reject"] as const)("settles before capture can %s and preserves the replacement checkpoint", async (completion) => {
      const checkpointGate = deferred<string>();
      const replacementGate = deferred<SubmitResult>();
      const oldEnvelope = { state: checkpointState, precast_shortcut_runtime: null };
      const replacementEnvelope = { state: choiceState, precast_shortcut_runtime: null };
      const oldSnapshot = {
        state: checkpointState, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
      };
      const replacementSnapshot = {
        state: choiceState, legalResult: buildLegalActionsResult({ actions: [] }), seq: nextSnapshotSeq(),
      };
      const exportPersistenceState = vi.fn<NonNullable<EngineAdapter["exportPersistenceState"]>>()
        .mockReturnValueOnce(checkpointGate.promise)
        .mockResolvedValue(JSON.stringify(replacementEnvelope));
      const adapter = buildEngineAdapterMock(checkpointState, {
        exportPersistenceState,
        submitAction: vi.fn().mockResolvedValueOnce({ events: [] }).mockReturnValueOnce(replacementGate.promise),
        getSnapshot: vi.fn().mockResolvedValueOnce(oldSnapshot).mockResolvedValue(replacementSnapshot),
      });
      seedStore(checkpointState, adapter);
      useGameStore.setState({
        gameId: null, pendingUndoId: null, lastCommittedSeq: 0, turnCheckpoints: [],
        waitingFor: checkpointState.waiting_for, legalActions: oldSnapshot.legalResult.actions,
        events: [], eventHistory: [], logHistory: [], nextLogSeq: 0,
      });
      const commit = vi.spyOn(useGameStore.getState(), "commitEngineSnapshot");
      const settled = vi.fn();
      const outcome = dispatchActionWithOutcome({ type: "PassPriority" }, 0).then((result) => {
        settled(result);
        return result;
      });
      const captureSettled = vi.fn();
      void checkpointGate.promise.then(captureSettled, captureSettled);
      await flushDispatchContinuations();
      // Submit and atomic fetch have finished; only the pre-action capture is outstanding.
      expect(adapter.submitAction).toHaveBeenCalledOnce();
      expect(adapter.getSnapshot).toHaveBeenCalledOnce();
      expect(exportPersistenceState).toHaveBeenCalledOnce();
      expect(exportPersistenceState.mock.invocationCallOrder[0]).toBeLessThan(
        adapter.submitAction.mock.invocationCallOrder[0],
      );
      expect(settled).not.toHaveBeenCalled();
      expect(commit).not.toHaveBeenCalled();
      expect(isDispatchIdle()).toBe(false);

      if (cause === "abandoned") clearPromptOverlayState();
      else abandonPendingDispatches({ cause: "undo" });
      await expect(outcome).resolves.toEqual({ status: "superseded", cause });
      expect(captureSettled).not.toHaveBeenCalled();
      expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause });
      expect(commit).not.toHaveBeenCalled();
      expect(useGameStore.getState().stateHistory).toEqual([]);
      expect(isDispatchIdle()).toBe(true);
      abandonPendingDispatches({ cause: cause === "undo" ? "abandoned" : "undo" });

      const replacementSettled = vi.fn();
      const replacement = dispatchActionWithOutcome({ type: "PassPriority" }, 0).then((result) => {
        replacementSettled(result);
        return result;
      });
      expect(adapter.submitAction).toHaveBeenCalledTimes(2);
      expect(exportPersistenceState).toHaveBeenCalledTimes(2);
      if (completion === "resolve") checkpointGate.resolve(JSON.stringify(oldEnvelope));
      else checkpointGate.reject(new Error("late checkpoint failure"));
      await flushDispatchContinuations();
      expect(captureSettled).toHaveBeenCalledOnce();
      expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause });
      expect(replacementSettled).not.toHaveBeenCalled();
      expect(commit).not.toHaveBeenCalled();
      expect(useGameStore.getState().gameState).toBe(checkpointState);
      expect(useGameStore.getState().lastCommittedSeq).toBe(0);
      expect(useGameStore.getState().stateHistory).toEqual([]);
      expect(useGameStore.getState().turnCheckpoints).toEqual([]);
      expect(isDispatchIdle()).toBe(false);
      await expect(dispatchActionWithOutcome({ type: "PassPriority" }, 0))
        .resolves.toEqual({ status: "superseded", cause: "duplicate" });
      expect(adapter.submitAction).toHaveBeenCalledTimes(2);

      replacementGate.resolve({ events: [] });
      await expect(replacement).resolves.toEqual({ status: "applied" });
      await flushDispatchContinuations();
      expect(commit).toHaveBeenCalledExactlyOnceWith(replacementSnapshot, expect.objectContaining({
        undoCheckpoint: replacementEnvelope,
      }));
      expect(adapter.getSnapshot).toHaveBeenCalledTimes(2);
      expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause });
      expect(replacementSettled).toHaveBeenCalledExactlyOnceWith({ status: "applied" });
      expect(useGameStore.getState().gameState).toBe(choiceState);
      expect(useGameStore.getState().waitingFor).toEqual(choiceState.waiting_for);
      expect(useGameStore.getState().legalActions).toEqual(replacementSnapshot.legalResult.actions);
      expect(useGameStore.getState().lastCommittedSeq).toBe(replacementSnapshot.seq);
      expect(useGameStore.getState().stateHistory).toEqual([{ state: replacementEnvelope, logSeq: 0 }]);
      expect(useGameStore.getState().turnCheckpoints).toEqual([]);
      expect(isDispatchIdle()).toBe(true);
    });
  });

});
