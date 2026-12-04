import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, GameEvent, GameState, SubmitResult } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX } from "../../constants/storage";
import { useGameStore } from "../../stores/gameStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { dispatchAction, restoreGameState } from "../dispatch";

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
}));

import { set as idbSet } from "idb-keyval";

function createMockState(overrides: Partial<GameState> = {}): GameState {
  return buildGameState({
    players: [],
    rng_seed: 42,
    waiting_for: buildPriorityWaitingFor(),
    ...overrides,
  });
}

function createMockAdapter(state: GameState): EngineAdapter {
  let currentState = state;
  return buildEngineAdapterMock(state, {
    getState: vi.fn().mockImplementation(() => Promise.resolve(currentState)),
    restoreState: vi.fn().mockImplementation(async (nextState: GameState) => {
      currentState = nextState;
    }),
  });
}

describe("restoreGameState", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useGameStore.setState({
      gameId: null,
      gameMode: null,
      gameState: null,
      events: [],
      eventHistory: [],
      logHistory: [],
      nextLogSeq: 0,
      adapter: null,
      waitingFor: null,
      legalActions: [],
      autoPassRecommended: false,
      spellCosts: {},
      legalActionsByObject: {},
      stateHistory: [],
      turnCheckpoints: [],
      lobbyProgress: null,
    });
  });

  it("signals a rewind, including one that keeps the game's checkpoints", async () => {
    const state = createMockState();
    useGameStore.setState({ adapter: createMockAdapter(state), gameState: state });
    const before = useGameStore.getState().rewindCount;

    await act(async () => {
      await restoreGameState(state, { preserveCheckpoints: true });
    });

    expect(useGameStore.getState().rewindCount).toBe(before + 1);
  });

  it("replaces active game state, clears stale histories, and persists the restored state", async () => {
    const oldState = createMockState({ turn_number: 3 });
    const importedState = createMockState({ turn_number: 9 });
    const adapter = createMockAdapter(oldState);
    const event: GameEvent = { type: "PriorityPassed", data: { player_id: 0 } };

    useGameStore.setState({
      gameId: "debug-import",
      adapter,
      gameState: oldState,
      waitingFor: oldState.waiting_for,
      events: [event],
      eventHistory: [event],
      logHistory: [{
        seq: 0,
        turn: 3,
        phase: "PreCombatMain",
        category: "Game",
        segments: [{ type: "Text", value: "old log" }],
        // Deliberately legacy: a restored session may contain persisted log
        // rows authored before presentation metadata existed.
      }],
      nextLogSeq: 1,
      stateHistory: [{ state: oldState, logSeq: 1 }],
      turnCheckpoints: [oldState],
    });

    let err: string | null = "not run";
    await act(async () => {
      err = await restoreGameState(importedState);
    });

    const store = useGameStore.getState();
    expect(err).toBeNull();
    expect(adapter.restoreState).toHaveBeenCalledWith(importedState);
    expect(store.gameState).toEqual(importedState);
    expect(store.waitingFor).toEqual(importedState.waiting_for);
    expect(store.events).toEqual([]);
    expect(store.eventHistory).toEqual([]);
    expect(store.logHistory).toEqual([]);
    expect(store.nextLogSeq).toBe(0);
    expect(store.stateHistory).toEqual([]);
    expect(store.turnCheckpoints).toEqual([]);
    expect(idbSet).toHaveBeenCalledWith(
      GAME_KEY_PREFIX + "debug-import",
      importedState,
      expect.anything(),
    );
    expect(idbSet).toHaveBeenCalledWith(
      GAME_CHECKPOINTS_PREFIX + "debug-import",
      [],
      expect.anything(),
    );
  });

  it("preserves turn checkpoints when requested", async () => {
    const oldState = createMockState({ turn_number: 3 });
    const checkpoint = createMockState({ turn_number: 2 });
    const restoredState = createMockState({ turn_number: 1 });
    const adapter = createMockAdapter(oldState);

    useGameStore.setState({
      gameId: "debug-checkpoint",
      adapter,
      gameState: oldState,
      waitingFor: oldState.waiting_for,
      turnCheckpoints: [checkpoint],
    });

    let err: string | null = "not run";
    await act(async () => {
      err = await restoreGameState(restoredState, { preserveCheckpoints: true });
    });

    const store = useGameStore.getState();
    expect(err).toBeNull();
    expect(adapter.restoreState).toHaveBeenCalledWith(restoredState, "checkpoint");
    expect(store.turnCheckpoints).toEqual([checkpoint]);
    expect(idbSet).toHaveBeenCalledWith(
      GAME_CHECKPOINTS_PREFIX + "debug-checkpoint",
      [checkpoint],
      expect.anything(),
    );
  });

  it("does not abandon gameplay or call the adapter for a rendered game-one debug point in game two", async () => {
    const checkpoint = createMockState({ game_number: 1 });
    const current = createMockState({ game_number: 2 });
    const adapter = createMockAdapter(current);
    useGameStore.setState({ adapter, gameState: current });
    const before = useGameStore.getState().rewindCount;

    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeTruthy();

    expect(adapter.restoreState).not.toHaveBeenCalled();
    expect(useGameStore.getState().rewindCount).toBe(before);
    expect(useGameStore.getState().gameState).toBe(current);
  });

  it("releases the dispatch mutex before accepting actions for the restored state", async () => {
    const oldState = createMockState({ turn_number: 3 });
    const restoredState = createMockState({ turn_number: 9 });
    let currentState = oldState;
    let releaseOldAction!: (result: SubmitResult) => void;
    const submitAction = vi
      .fn<EngineAdapter["submitAction"]>()
      .mockImplementationOnce(
        () =>
          new Promise<SubmitResult>((resolve) => {
            releaseOldAction = resolve;
          }),
      )
      .mockResolvedValue({ events: [], log_entries: [] } as SubmitResult);
    const getSnapshot = vi
      .fn<EngineAdapter["getSnapshot"]>()
      .mockImplementation(async (): Promise<EngineSnapshot> => ({
        state: currentState,
        legalResult: buildLegalActionsResult(),
        seq: nextSnapshotSeq(),
      }));
    const adapter = buildEngineAdapterMock(oldState, {
      submitAction,
      getSnapshot,
      restoreState: vi.fn(async (state: GameState) => {
        currentState = state;
      }),
    });

    useGameStore.setState({
      adapter,
      gameMode: "ai",
      gameState: oldState,
      waitingFor: oldState.waiting_for,
    });

    const oldDispatch = dispatchAction({ type: "PassPriority" } as GameAction, 0);
    expect(submitAction).toHaveBeenCalledTimes(1);

    await expect(restoreGameState(restoredState)).resolves.toBeNull();

    // The old action is still awaiting the adapter, but it must not keep the
    // restored game's response queued behind the old dispatch generation.
    const restoredDispatch = dispatchAction(
      { type: "DecideOptionalEffect", data: { accept: true } } as GameAction,
      0,
    );
    expect(submitAction).toHaveBeenCalledTimes(2);
    await expect(restoredDispatch).resolves.toBeUndefined();

    releaseOldAction({ events: [], log_entries: [] } as SubmitResult);
    await expect(oldDispatch).resolves.toBeUndefined();

    // The stale action cannot fetch or commit a snapshot after the restore.
    expect(getSnapshot).toHaveBeenCalledTimes(2);
    expect(useGameStore.getState().gameState).toEqual(restoredState);
  });
});
