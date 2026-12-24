/**
 * A player on Auto-pass picks Normal while another action is in flight, so the
 * pick queues behind it, and then Undoes. The Undo empties the dispatch queue and
 * the engine carries its live Auto-pass into the restored game. The pick is the
 * player's explicit exit from Auto-pass, so it is put back and sent once the queue
 * is clear: the restored engine and the mode chip settle on Normal without a
 * second click.
 *
 * Runs the REAL dispatch queue and the REAL preference sync against a scripted
 * adapter, like `dispatchTurnControlPayCostQueue.test.ts`.
 */
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  EngineAdapter,
  EngineSnapshot,
  GameAction,
  GameState,
  PriorityPassingMode,
  SubmitResult,
} from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import { effectivePriorityPassingMode, selectPriorityMode } from "../../stores/effectivePriorityPassingMode";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction } from "../dispatch";

const PASS: GameAction = { type: "PassPriority" };

/** An engine holding P0's Auto-pass, which applies the mode actions it is sent. */
function scriptedEngine() {
  const modes: Record<number, PriorityPassingMode> = { 0: "AutoPass" };
  const board = (): GameState =>
    buildGameState({
      waiting_for: buildPriorityWaitingFor(),
      active_player: 1,
      priority_player: 0,
      turn_number: 2,
      priority_passing_modes: { ...modes },
    });
  const legal = buildLegalActionsResult({ actions: [PASS] });
  const adapter: EngineAdapter = {
    initialize: vi.fn().mockResolvedValue(undefined),
    initializeGame: vi.fn().mockResolvedValue({ events: [] } as SubmitResult),
    restoreState: vi.fn(),
    dispose: vi.fn(),
    submitAction: vi.fn(async (action: GameAction): Promise<SubmitResult> => {
      if (action.type === "SetPriorityPassingMode") {
        if (action.data.mode === "Standard") delete modes[0];
        else modes[0] = action.data.mode;
        return { events: [], log_entries: [] };
      }
      // A pass whose animation holds the dispatch mutex.
      return { events: [{ type: "LifeChanged", data: { player_id: 1, amount: -1 } }], log_entries: [] };
    }),
    getState: vi.fn(async () => board()),
    getLegalActions: vi.fn(async () => legal),
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => ({
      state: board(),
      legalResult: legal,
      seq: nextSnapshotSeq(),
    })),
  };
  return { adapter, modes };
}

const modeSends = (adapter: EngineAdapter) =>
  vi.mocked(adapter.submitAction).mock.calls.flatMap(([action]) =>
    action.type === "SetPriorityPassingMode" ? [action.data.mode] : [],
  );

describe("a Normal pick an Undo took off the dispatch queue", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [], animationSpeedMultiplier: 1 });
    vi.useFakeTimers();
  });

  afterEach(() => {
    cleanup();
    abandonPendingDispatches();
    vi.useRealTimers();
  });

  it("is sent again, so the restored engine and the mode chip settle on Normal", async () => {
    const { adapter, modes } = scriptedEngine();
    const board = adapter.getState as () => Promise<GameState>;
    const initial = await board();
    useGameStore.setState({
      gameId: null,
      gameMode: "ai",
      adapter,
      gameState: initial,
      waitingFor: initial.waiting_for,
      legalActions: [PASS],
      events: [],
      eventHistory: [],
      logHistory: [],
      nextLogSeq: 0,
      stateHistory: [],
      turnCheckpoints: [],
      lastCommittedSeq: 0,
    });
    renderHook(() => useGameplayPreferencesSync());
    await vi.runAllTimersAsync();
    expect(effectivePriorityPassingMode()).toBe("AutoPass");

    // Another action is in flight, so the Normal pick queues behind it.
    const inFlight = dispatchAction(PASS, 0);
    await vi.advanceTimersByTimeAsync(0);
    vi.mocked(adapter.submitAction).mockClear();
    act(() => selectPriorityMode("Standard"));
    await vi.advanceTimersByTimeAsync(0);
    expect(modeSends(adapter)).toEqual([]);

    // The Undo: it empties the queue while it runs, and its restored board still
    // holds the engine's live Auto-pass.
    useGameStore.setState({ pendingUndoId: 1 });
    abandonPendingDispatches({ cause: "undo" });
    useGameStore.setState({ pendingUndoId: null, rewindCount: 1, gameState: await board(), engineCommitEpoch: 5 });
    await vi.runAllTimersAsync();
    await inFlight;

    expect(modes[0]).toBeUndefined();
    expect(modeSends(adapter)).toEqual(["Standard"]);
    expect(effectivePriorityPassingMode()).toBe("Standard");
    expect(useGameStore.getState().priorityModeRequest).toBeNull();
  });
});
