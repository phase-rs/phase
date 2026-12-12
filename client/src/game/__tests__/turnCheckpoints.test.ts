import "fake-indexeddb/auto";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameEvent, GameState } from "../../adapter/types";
import { loadCheckpoints, saveCheckpoints, saveResumableGameStrict } from "../../services/gamePersistence";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction } from "../dispatch";

/**
 * Debug-rewind checkpoints have the same provenance requirement as undo
 * checkpoints: rendered screen states are viewer projections
 * (`wire_projection`) that the restore ingress fails closed on, so turn
 * boundaries must capture the engine-authored trusted envelope. Unlike undo
 * (pre-action), the turn checkpoint is post-action — the TurnStarted event
 * fired during this action, so "saved at turn start" is the new turn's
 * opening state.
 */
describe("turn checkpoints", () => {
  beforeEach(() => {
    // Instant animations: steps still normalize (proving the TurnStarted
    // event flows through the real pipeline) without timer waits.
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  });

  function seedStore(state: GameState, adapter: EngineAdapter) {
    useGameStore.setState({
      adapter,
      gameState: state,
      localPosition: mockLocalPosition(state),
      gameMode: "ai",
      aiSeatIds: [],
      stateHistory: [],
      turnCheckpoints: [],
      waitingFor: null,
    });
  }

  function turnStartedEvent(turnNumber: number): GameEvent {
    return { type: "TurnStarted", data: { player_id: 0, turn_number: turnNumber } } as GameEvent;
  }

  it("TurnStarted pushes the trusted post-action envelope", async () => {
    const preState = buildGameState({ turn_number: 1, stack: [] });
    const postState = buildGameState({ turn_number: 2, stack: [] });
    const undoEnvelope = { state: preState, precast_shortcut_runtime: null };
    const turnEnvelope = { state: postState, precast_shortcut_runtime: null };
    const exportPersistenceState = vi
      .fn()
      .mockResolvedValueOnce(JSON.stringify(undoEnvelope))
      .mockResolvedValue(JSON.stringify(turnEnvelope));
    const submitAction = vi.fn().mockResolvedValue({ events: [turnStartedEvent(2)] });
    const adapter = buildEngineAdapterMock(preState, {
      exportPersistenceState,
      submitAction,
      getState: vi.fn().mockResolvedValue(postState),
    });
    seedStore(preState, adapter);

    await dispatchAction({ type: "PassPriority" }, 0);

    // Two captures with the submit strictly between: undo is pre-action,
    // the turn checkpoint is post-action.
    expect(exportPersistenceState).toHaveBeenCalledTimes(2);
    const [undoCapture, turnCapture] = exportPersistenceState.mock.invocationCallOrder;
    const [submit] = submitAction.mock.invocationCallOrder;
    expect(undoCapture).toBeLessThan(submit);
    expect(submit).toBeLessThan(turnCapture);
    expect(useGameStore.getState().stateHistory).toEqual([{ state: undoEnvelope, scope: mockLocalPosition(preState).scope, undoWindow: 0, logSeq: 0 }]);
    expect(useGameStore.getState().turnCheckpoints).toEqual([{ state: turnEnvelope, scope: mockLocalPosition(postState).scope }]);
  });

  it("action without TurnStarted leaves turnCheckpoints untouched", async () => {
    const state = buildGameState({ turn_number: 1, stack: [] });
    const envelope = { state, precast_shortcut_runtime: null };
    const adapter = buildEngineAdapterMock(state, {
      exportPersistenceState: vi.fn().mockResolvedValue(JSON.stringify(envelope)),
    });
    seedStore(state, adapter);

    await dispatchAction({ type: "PassPriority" }, 0);

    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(useGameStore.getState().turnCheckpoints).toHaveLength(0);
  });

  it("TurnStarted without trusted export skips the boundary without failing the action", async () => {
    const preState = buildGameState({ turn_number: 1, stack: [] });
    const postState = buildGameState({ turn_number: 2, stack: [] });
    const submitAction = vi.fn().mockResolvedValue({ events: [turnStartedEvent(2)] });
    const adapter = buildEngineAdapterMock(preState, {
      submitAction,
      getState: vi.fn().mockResolvedValue(postState),
    });
    seedStore(preState, adapter);

    await dispatchAction({ type: "PassPriority" }, 0);

    expect(submitAction).toHaveBeenCalledOnce();
    expect(useGameStore.getState().turnCheckpoints).toHaveLength(0);
    expect(useGameStore.getState().gameState).toBe(postState);
  });

  it("TurnStarted capture resolving after a session boundary is discarded", async () => {
    const preState = buildGameState({ turn_number: 1, stack: [] });
    const postState = buildGameState({ turn_number: 2, stack: [] });
    let resolveTurnExport!: (json: string) => void;
    const turnExport = new Promise<string>((resolve) => {
      resolveTurnExport = resolve;
    });
    const exportPersistenceState = vi
      .fn()
      .mockResolvedValueOnce(JSON.stringify({ state: preState, precast_shortcut_runtime: null }))
      .mockReturnValue(turnExport);
    const adapter = buildEngineAdapterMock(preState, {
      exportPersistenceState,
      submitAction: vi.fn().mockResolvedValue({ events: [turnStartedEvent(2)] }),
      getState: vi.fn().mockResolvedValue(postState),
    });
    seedStore(preState, adapter);

    const inFlight = dispatchAction({ type: "PassPriority" }, 0);
    // Wait for the turn capture to start, then turn the session over while
    // it is in flight: the resolving checkpoint must be discarded.
    await vi.waitFor(() => expect(exportPersistenceState).toHaveBeenCalledTimes(2));
    abandonPendingDispatches();
    resolveTurnExport(JSON.stringify({ state: postState, precast_shortcut_runtime: null }));
    await inFlight;

    expect(useGameStore.getState().turnCheckpoints).toHaveLength(0);
  });

  it("discards a late game-one turn capture and persists a fresh game-two capture", async () => {
    useGameStore.getState().reset();
    const gameId = "turn-checkpoints-best-of-three";
    const gameOne = {
      game_number: 1, match_phase: "InGame", match_score: { p0_wins: 0, p1_wins: 0, draws: 0 },
    } as const;
    const gameTwo = {
      game_number: 2, match_phase: "InGame", match_score: { p0_wins: 1, p1_wins: 0, draws: 0 },
    } as const;
    const gameOneBefore = buildGameState({ ...gameOne, turn_number: 1, stack: [] });
    const gameOneAfter = buildGameState({ ...gameOne, turn_number: 2, stack: [] });
    const gameTwoBefore = buildGameState({ ...gameTwo, turn_number: 1, stack: [] });
    const gameTwoAfter = buildGameState({ ...gameTwo, turn_number: 2, stack: [] });
    const initialCheckpoint = { state: gameOneBefore, precast_shortcut_runtime: null };
    const lateCheckpoint = { state: gameOneAfter, precast_shortcut_runtime: null };
    const nextCheckpoint = { state: gameTwoAfter, precast_shortcut_runtime: null };
    let releaseTurnExport!: (json: string) => void;
    const heldTurnExport = new Promise<string>((resolve) => { releaseTurnExport = resolve; });
    const exportPersistenceState = vi.fn()
      .mockResolvedValueOnce(JSON.stringify(initialCheckpoint)) // Undo
      .mockResolvedValueOnce(JSON.stringify(lateCheckpoint)) // Autosave
      .mockReturnValueOnce(heldTurnExport); // Turn checkpoint
    const submitAction = vi.fn()
      .mockResolvedValueOnce({ events: [turnStartedEvent(2)] })
      .mockResolvedValueOnce({ events: [turnStartedEvent(2)] });
    const adapter = buildEngineAdapterMock(gameOneBefore, {
      exportPersistenceState,
      submitAction,
      getState: vi.fn()
        .mockResolvedValueOnce(gameOneAfter)
        .mockResolvedValueOnce(gameTwoBefore)
        .mockResolvedValueOnce(gameTwoAfter),
    });
    seedStore(gameOneBefore, adapter);
    useGameStore.setState({ gameId, turnCheckpoints: [{ state: initialCheckpoint, scope: mockLocalPosition(gameOneBefore).scope! }] });
    const { gameSessionGeneration } = useGameStore.getState();
    await saveCheckpoints(gameId, [initialCheckpoint]);
    expect(await loadCheckpoints(gameId)).toEqual([initialCheckpoint]);

    const pass = { type: "PassPriority" } as const;
    const pendingGameOne = dispatchAction(pass, 0);
    try {
      await vi.waitFor(() => expect(exportPersistenceState).toHaveBeenCalledTimes(3));
      expect(submitAction).toHaveBeenCalledExactlyOnceWith(pass, 0);
      const [undoExport, autosaveExport, turnExport] = exportPersistenceState.mock.invocationCallOrder;
      const [submit] = submitAction.mock.invocationCallOrder;
      expect(undoExport).toBeLessThan(submit);
      expect(submit).toBeLessThan(autosaveExport);
      expect(autosaveExport).toBeLessThan(turnExport);

      const newer = await adapter.getSnapshot();
      expect(newer.state).toBe(gameTwoBefore);
      expect(useGameStore.getState().commitEngineSnapshot(newer)).toBe(true);
      expect(useGameStore.getState().turnCheckpoints).toEqual([]);
      await vi.waitFor(async () => expect(await loadCheckpoints(gameId)).toEqual([]));
    } finally {
      releaseTurnExport(JSON.stringify(lateCheckpoint));
      await pendingGameOne;
    }

    const afterGameOne = useGameStore.getState();
    expect(afterGameOne.adapter).toBe(adapter);
    expect(afterGameOne).toMatchObject({ gameId, gameSessionGeneration });
    expect(afterGameOne.eventHistory).toContainEqual(turnStartedEvent(2));
    expect(afterGameOne.gameState).toBe(gameTwoBefore);
    expect(afterGameOne.turnCheckpoints).toEqual([]);
    // Drain earlier writes for this game without replacing the checkpoint key.
    await saveResumableGameStrict(gameId, { state: gameTwoBefore, precast_shortcut_runtime: null });
    expect(await loadCheckpoints(gameId)).toEqual([]);

    exportPersistenceState
      .mockResolvedValueOnce(JSON.stringify({ state: gameTwoBefore, precast_shortcut_runtime: null }))
      .mockResolvedValue(JSON.stringify(nextCheckpoint));
    await dispatchAction(pass, 0);

    expect(submitAction).toHaveBeenNthCalledWith(2, pass, 0);
    expect(exportPersistenceState).toHaveBeenCalledTimes(6);
    expect(useGameStore.getState().gameState).toBe(gameTwoAfter);
    expect(useGameStore.getState().turnCheckpoints).toEqual([{ state: nextCheckpoint, scope: mockLocalPosition(gameTwoAfter).scope }]);
    await vi.waitFor(async () => expect(await loadCheckpoints(gameId)).toEqual([nextCheckpoint]));
  });
});

it("does not attribute an export from a different turn to TurnStarted", async () => {
  useGameStore.getState().reset();
  const before = buildGameState({ game_number: 2, turn_number: 4, stack: [] });
  const post = buildGameState({ game_number: 2, turn_number: 5, stack: [] });
  const later = buildGameState({ game_number: 2, turn_number: 6, stack: [] });
  const exportPersistenceState = vi.fn()
    .mockResolvedValueOnce(JSON.stringify({ state: before }))
    .mockResolvedValueOnce(JSON.stringify({ state: later }));
  const submitAction = vi.fn().mockResolvedValue({
    events: [{ type: "TurnStarted", data: { player_id: 0, turn_number: 5 } }],
  });
  const adapter = buildEngineAdapterMock(before, {
    exportPersistenceState,
    submitAction,
    getState: vi.fn().mockResolvedValue(post),
  });
  useGameStore.setState({ adapter, gameMode: "local", gameState: before, localPosition: mockLocalPosition(before), waitingFor: before.waiting_for });
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });

  await dispatchAction({ type: "PassPriority" }, 0);

  expect(submitAction).toHaveBeenCalledOnce();
  expect(exportPersistenceState).toHaveBeenCalledTimes(2);
  expect(useGameStore.getState().gameState?.turn_number).toBe(5);
  expect(useGameStore.getState().turnCheckpoints).toEqual([]);
});


it("skips post-turn capture when the first snapshot already belongs to a later engine turn", async () => {
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  const before = buildGameState({ turn_number: 4, stack: [] });
  const later = buildGameState({ turn_number: 6, stack: [] });
  const event: GameEvent = { type: "TurnStarted", data: { player_id: 0, turn_number: 5 } };
  const captureLocalCheckpoint = vi.fn<NonNullable<EngineAdapter["captureLocalCheckpoint"]>>()
    .mockResolvedValueOnce({ kind: "captured", state: { state: before }, context: mockLocalPosition(before) })
    .mockResolvedValue({ kind: "captured", state: { state: later }, context: mockLocalPosition(later) });
  const adapter = buildEngineAdapterMock(before, {
    submitAction: vi.fn().mockResolvedValue({ events: [event] }),
    getState: vi.fn().mockResolvedValue(later),
    captureLocalCheckpoint,
  });
  useGameStore.setState({ adapter, gameMode: "local", gameState: before, localPosition: mockLocalPosition(before) });

  await dispatchAction({ type: "PassPriority" }, 0);

  expect(captureLocalCheckpoint).toHaveBeenCalledExactlyOnceWith();
  expect(useGameStore.getState().eventHistory).toContainEqual(event);
  expect(useGameStore.getState().gameState).toBe(later);
  expect(useGameStore.getState().turnCheckpoints).toEqual([]);
});
