/**
 * An Auto-pass pick lasts until its owner's next expiry boundary, so a pick that
 * is queued behind other work must not start the mode after that boundary, nor
 * after the request that carried it was replaced.
 *
 * P0 picks Auto-pass while the board still shows the opponent's end step and the
 * last pass of that turn is in flight (the dispatch mutex is held by its animation
 * window). The pick queues behind that pass. By the time it would reach the engine
 * the board shows a later boundary of P0's (`Player.auto_pass_boundary`: its own turn
 * began, whatever turn it shows now), or P0 picked another mode meanwhile. The queue
 * drops it either way, so the first window of P0's turn keeps the mode P0 had. A
 * board that moved on to an opponent's turn alone crosses nothing: that pick is sent.
 *
 * Runs the REAL dispatch pipeline against a scripted adapter, like
 * `dispatchTurnControlPayCostQueue.test.ts`.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, GameState, SubmitResult } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import type { PriorityModeRequest } from "../../stores/gameStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { dispatchAction, dispatchActionForGameSession } from "../dispatch";

const PASS: GameAction = { type: "PassPriority" };
const autoPass = (boundary: number): Extract<GameAction, { type: "SetPriorityPassingMode" }> => ({
  type: "SetPriorityPassingMode",
  data: { mode: "AutoPass", boundary },
});

/** A board showing `turn`, whose active seat is `active`, at P0's expiry boundary `boundary`. */
const board = (turn: number, active: number, boundary: number): GameState =>
  buildGameState({
    waiting_for: buildPriorityWaitingFor(),
    active_player: active,
    priority_player: 0,
    turn_number: turn,
    players: buildPlayers([{ id: 0, auto_pass_boundary: boundary }, 1]),
  });

/** An engine that moves from one board to the next once the last pass reaches it. */
function scriptedAdapter(before: GameState, after: GameState): EngineAdapter {
  let advanced = false;
  const state = (): GameState => (advanced ? after : before);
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

/** Seeds the store with `shown` and the pick as the preference sync hands it off. */
function seed(adapter: EngineAdapter, shown: GameState, request: Partial<PriorityModeRequest>): {
  generation: number;
  handedOff: PriorityModeRequest;
} {
  useGameStore.setState({
    gameId: null,
    gameMode: "ai",
    adapter,
    gameState: shown,
    waitingFor: shown.waiting_for,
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
  const handedOff: PriorityModeRequest = { mode: "AutoPass", generation, sent: true, ...request };
  useGameStore.setState({ priorityModeRequest: handedOff });
  return { generation, handedOff };
}

/** The mode picks that reached the engine, as the data each carried. */
const modeSends = (adapter: EngineAdapter) =>
  vi.mocked(adapter.submitAction).mock.calls
    .map(([action]) => action)
    .filter((action) => action.type === "SetPriorityPassingMode");

describe("an Auto-pass pick queued behind the last pass of its turn", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    // A real animation window keeps the dispatch mutex held across the pick.
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    vi.useFakeTimers();
  });

  /** Queues `pick` behind the last pass of the turn shown, then lets both run. */
  async function queuePickBehindLastPass(
    adapter: EngineAdapter,
    generation: number,
    pick: Extract<GameAction, { type: "SetPriorityPassingMode" }>,
    stillWanted?: () => boolean,
    whileWaiting?: () => void,
  ): Promise<boolean> {
    const lastPass = dispatchAction(PASS, 0);
    await vi.advanceTimersByTimeAsync(0);
    const sent = dispatchActionForGameSession(pick, adapter, generation, 0, stillWanted);
    whileWaiting?.();
    await vi.runAllTimersAsync();
    await lastPass;
    return sent;
  }

  it("is dropped once the owner's next turn has begun, so the owner keeps the first window in the previous mode", async () => {
    const adapter = scriptedAdapter(board(2, 1, 0), board(3, 0, 1));
    const { generation } = seed(adapter, board(2, 1, 0), { boundary: 0 });

    expect(await queuePickBehindLastPass(adapter, generation, autoPass(0))).toBe(false);
    expect(useGameStore.getState().gameState?.turn_number).toBe(3);
    expect(modeSends(adapter)).toHaveLength(0);
    // Nothing installed Auto-pass on the owner's turn: the board's mode is untouched.
    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBeUndefined();
  });

  it("is dropped when the board it lands on shows an opponent's turn but the owner's own turn passed in between", async () => {
    // Remote updates coalesce: the board that arrives is the newest one, an opponent's
    // turn, and the owner's turn that began and ended before it is only in its history.
    // The boundary count still shows that it passed.
    const adapter = scriptedAdapter(board(2, 1, 0), board(4, 1, 1));
    const { generation } = seed(adapter, board(2, 1, 0), { boundary: 0 });

    expect(await queuePickBehindLastPass(adapter, generation, autoPass(0))).toBe(false);
    expect(useGameStore.getState().gameState?.active_player).toBe(1);
    expect(modeSends(adapter)).toHaveLength(0);
  });

  it("is dropped when the opening begin-game actions finished while it waited, though the turn number did not move", async () => {
    const adapter = scriptedAdapter(board(1, 0, 1), board(1, 0, 2));
    const { generation } = seed(adapter, board(1, 0, 1), { boundary: 1 });

    expect(await queuePickBehindLastPass(adapter, generation, autoPass(1))).toBe(false);
    expect(useGameStore.getState().gameState?.turn_number).toBe(1);
    expect(modeSends(adapter)).toHaveLength(0);
  });

  it("still reaches the engine when no boundary of the owner's passed", async () => {
    const adapter = scriptedAdapter(board(2, 1, 0), board(3, 1, 0));
    const { generation } = seed(adapter, board(2, 1, 0), { boundary: 0 });

    expect(await queuePickBehindLastPass(adapter, generation, autoPass(0))).toBe(true);
    expect(modeSends(adapter)).toEqual([autoPass(0)]);
  });

  it("is installed when the board moves on to an opponent's turn, which crosses no boundary of the owner's", async () => {
    // Picked at the end of the owner's own turn, to skip the opponent's turn.
    const adapter = scriptedAdapter(board(3, 0, 1), board(4, 1, 1));
    const { generation } = seed(adapter, board(3, 0, 1), { boundary: 1 });

    expect(await queuePickBehindLastPass(adapter, generation, autoPass(1))).toBe(true);
    expect(useGameStore.getState().gameState?.turn_number).toBe(4);
    expect(modeSends(adapter)).toEqual([autoPass(1)]);
  });

  it("is dropped when its request was replaced while it waited, whatever board it lands on", async () => {
    const adapter = scriptedAdapter(board(2, 1, 0), board(3, 1, 0));
    const { generation, handedOff } = seed(adapter, board(2, 1, 0), { boundary: 0 });
    const stillWanted = () => useGameStore.getState().priorityModeRequest === handedOff;

    // The player picks Normal while the pick waits: it replaces the request.
    const sent = await queuePickBehindLastPass(adapter, generation, autoPass(0), stillWanted, () =>
      useGameStore.setState({ priorityModeRequest: { mode: "Standard", generation, sent: false } }),
    );

    expect(sent).toBe(false);
    expect(modeSends(adapter)).toHaveLength(0);
  });

  it("is dropped when its request is gone, as when a recovery started another session", async () => {
    const adapter = scriptedAdapter(board(2, 1, 0), board(3, 1, 0));
    const { generation, handedOff } = seed(adapter, board(2, 1, 0), { boundary: 0 });
    const stillWanted = () => useGameStore.getState().priorityModeRequest === handedOff;

    const sent = await queuePickBehindLastPass(adapter, generation, autoPass(0), stillWanted, () =>
      useGameStore.setState({ priorityModeRequest: null }),
    );

    expect(sent).toBe(false);
    expect(modeSends(adapter)).toHaveLength(0);
  });

  it("is sent when it is still its request's pick and no boundary passed", async () => {
    const adapter = scriptedAdapter(board(2, 1, 0), board(3, 1, 0));
    const { generation, handedOff } = seed(adapter, board(2, 1, 0), { boundary: 0 });
    const stillWanted = () => useGameStore.getState().priorityModeRequest === handedOff;

    expect(await queuePickBehindLastPass(adapter, generation, autoPass(0), stillWanted)).toBe(true);
    expect(modeSends(adapter)).toEqual([autoPass(0)]);
  });
});
