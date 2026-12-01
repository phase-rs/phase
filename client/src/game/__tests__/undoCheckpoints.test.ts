import { describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameState, SubmitResult } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { dispatchAction, dispatchActionWithOutcome, isDispatchIdle, undoLastAction } from "../dispatch";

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
    const state = buildGameState({ turn_number: 2, stack: [] });
    const previous = buildGameState({ turn_number: 1, stack: [] });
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
    release({ events: [] });
    await expect(inFlight).resolves.toEqual({ status: "superseded", cause: "undo" });
    expect(settlements).toEqual(["queued", "in-flight"]);
    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledExactlyOnceWith(envelope);
    expect(useGameStore.getState().gameState).toBe(previous);
    expect(useGameStore.getState().lastCommittedSeq).toBe(restoredSeq);
    expect(useGameStore.getState().stateHistory).toEqual([]);
    expect(isDispatchIdle()).toBe(true);
  });

});
