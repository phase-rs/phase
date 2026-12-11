/**
 * An Auto-pass pick lasts until its owner's next turn begins, so a pick made on
 * the board of one turn must not be installed after the owner's next turn began.
 *
 * P0 picks Auto-pass while the board still shows the opponent's end step and the
 * last pass of that turn is in flight (the dispatch mutex is held by its animation
 * window). The pick queues behind that pass. By the time it would reach the engine,
 * P0's own turn has begun, so installing it would pass through the turn P0 meant to
 * play. The queue drops it; the first window of P0's turn keeps the mode P0 had.
 *
 * Runs the REAL dispatch pipeline against a scripted adapter, like
 * `dispatchTurnControlPayCostQueue.test.ts`.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, GameState, SubmitResult } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { dispatchAction, dispatchActionForGameSession } from "../dispatch";

const OPPONENT_END_STEP_TURN = 2;
const OWNER_TURN = 3;

const PASS: GameAction = { type: "PassPriority" };
const AUTO_PASS: GameAction = { type: "SetPriorityPassingMode", data: { mode: "AutoPass" } };

const opponentsEndStep = (): GameState =>
  buildGameState({
    waiting_for: buildPriorityWaitingFor(),
    active_player: 1,
    priority_player: 0,
    turn_number: OPPONENT_END_STEP_TURN,
  });

const ownersFirstWindow = (): GameState =>
  buildGameState({
    waiting_for: buildPriorityWaitingFor(),
    active_player: 0,
    priority_player: 0,
    turn_number: OWNER_TURN,
  });

const OWNER_END_STEP_TURN = 3;
const OPPONENT_TURN = 4;

const ownersEndStep = (): GameState =>
  buildGameState({
    waiting_for: buildPriorityWaitingFor(),
    active_player: 0,
    priority_player: 0,
    turn_number: OWNER_END_STEP_TURN,
  });

const opponentsFirstWindow = (): GameState =>
  buildGameState({
    waiting_for: buildPriorityWaitingFor(),
    active_player: 1,
    priority_player: 0,
    turn_number: OPPONENT_TURN,
  });

/** An engine that moves from one board to the next once the last pass reaches it. */
function scriptedAdapter(
  before: () => GameState = opponentsEndStep,
  after: () => GameState = ownersFirstWindow,
): EngineAdapter {
  let advanced = false;
  const state = (): GameState => (advanced ? after() : before());
  const legal = buildLegalActionsResult({ actions: [PASS] });
  return {
    initialize: vi.fn().mockResolvedValue(undefined),
    initializeGame: vi.fn().mockResolvedValue({ events: [] } as SubmitResult),
    restoreState: vi.fn(),
    dispose: vi.fn(),
    submitAction: vi.fn(async (action: GameAction): Promise<SubmitResult> => {
      if (action.type === "PassPriority") advanced = true;
      return {
        events: [{ type: "LifeChanged", data: { player_id: 1, amount: -1 } }],
        log_entries: [],
      };
    }),
    getState: vi.fn(async () => state()),
    getLegalActions: vi.fn(async () => legal),
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => ({
      state: state(),
      legalResult: legal,
      seq: nextSnapshotSeq(),
    })),
  };
}

function seed(adapter: EngineAdapter, pickTurn: number, board: GameState = opponentsEndStep()): number {
  useGameStore.setState({
    gameId: null,
    gameMode: "ai",
    adapter,
    gameState: board,
    waitingFor: board.waiting_for,
    legalActions: [PASS],
    events: [],
    eventHistory: [],
    logHistory: [],
    nextLogSeq: 0,
    stateHistory: [],
    turnCheckpoints: [],
    lastCommittedSeq: 0,
  });
  const generation = useGameStore.getState().gameSessionGeneration;
  // The pick as the preference sync hands it off: made on `pickTurn`'s board.
  useGameStore.setState({
    priorityModeRequest: { mode: "AutoPass", generation, sent: true, turn: pickTurn },
  });
  return generation;
}

const modeSends = (adapter: EngineAdapter) =>
  vi.mocked(adapter.submitAction).mock.calls.filter(([action]) => action.type === "SetPriorityPassingMode");

describe("an Auto-pass pick queued behind the last pass of its turn", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    // A real animation window keeps the dispatch mutex held across the pick.
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    vi.useFakeTimers();
  });

  it("is dropped once the owner's next turn has begun, so the owner keeps the first window in the previous mode", async () => {
    const adapter = scriptedAdapter();
    const generation = seed(adapter, OPPONENT_END_STEP_TURN);

    const lastPass = dispatchAction(PASS, 0);
    await vi.advanceTimersByTimeAsync(0);
    const pick = dispatchActionForGameSession(AUTO_PASS, adapter, generation, 0);
    await vi.runAllTimersAsync();
    await lastPass;

    expect(await pick).toBe(false);
    expect(useGameStore.getState().gameState?.turn_number).toBe(OWNER_TURN);
    expect(modeSends(adapter)).toHaveLength(0);
    // Nothing installed Auto-pass on the owner's turn: the board's mode is untouched.
    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBeUndefined();
  });

  it("still reaches the engine when the board's turn did not change", async () => {
    const adapter = scriptedAdapter();
    // Stamped with the turn the board shows when it reaches the engine: the boundary it was made for is still ahead.
    const generation = seed(adapter, OWNER_TURN);

    const lastPass = dispatchAction(PASS, 0);
    await vi.advanceTimersByTimeAsync(0);
    const pick = dispatchActionForGameSession(AUTO_PASS, adapter, generation, 0);
    await vi.runAllTimersAsync();
    await lastPass;

    expect(await pick).toBe(true);
    expect(modeSends(adapter)).toHaveLength(1);
  });

  it("is installed when the board moves on to an opponent's turn, which crosses no expiry boundary", async () => {
    const adapter = scriptedAdapter(ownersEndStep, opponentsFirstWindow);
    // Picked at the end of the owner's own turn, to skip the opponent's turn.
    const generation = seed(adapter, OWNER_END_STEP_TURN, ownersEndStep());

    const lastPass = dispatchAction(PASS, 0);
    await vi.advanceTimersByTimeAsync(0);
    const pick = dispatchActionForGameSession(AUTO_PASS, adapter, generation, 0);
    await vi.runAllTimersAsync();
    await lastPass;

    expect(await pick).toBe(true);
    expect(useGameStore.getState().gameState?.turn_number).toBe(OPPONENT_TURN);
    expect(modeSends(adapter)).toHaveLength(1);
  });
});
