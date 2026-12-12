import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, GameEvent, GameState, SubmitResult } from "../../adapter/types";
import { AdapterError, AdapterErrorCode, nextSnapshotSeq } from "../../adapter/types";
import { GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX } from "../../constants/storage";
import i18n from "../../i18n";
import { bindLocalGame, claimLocalInstallation, useGameStore } from "../../stores/gameStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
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
  setMany: vi.fn().mockResolvedValue(undefined),
}));

import { setMany as idbSetMany } from "idb-keyval";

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
    mutateLocal: vi.fn(),
    getState: vi.fn().mockImplementation(() => Promise.resolve(currentState)),
    exportPersistenceState: vi.fn(async () => JSON.stringify(currentState)),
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
      localPosition: undefined,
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
    useGameStore.setState({ adapter: createMockAdapter(state), gameState: state, localPosition: mockLocalPosition(state) });
    const { adapter } = useGameStore.getState();
    claimLocalInstallation(adapter!);
    bindLocalGame(adapter!, mockLocalPosition(state));
    const before = useGameStore.getState().rewindCount;

    await act(async () => {
      await restoreGameState({ state, scope: mockLocalPosition(state).scope! }, { preserveCheckpoints: true });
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
      stateHistory: [{ state: oldState, scope: mockLocalPosition(oldState).scope!, undoWindow: 0, logSeq: 1 }],
      turnCheckpoints: [{ state: oldState, scope: mockLocalPosition(oldState).scope! }],
    });

    let err: string | null = "not run";
    await act(async () => {
      err = await restoreGameState(importedState);
    });

    const store = useGameStore.getState();
    expect(err).toBeNull();
    expect(adapter.restoreState).toHaveBeenCalledWith(importedState, undefined, expect.any(Function));
    expect(store.gameState).toEqual(importedState);
    expect(store.waitingFor).toEqual(importedState.waiting_for);
    expect(store.events).toEqual([]);
    expect(store.eventHistory).toEqual([]);
    expect(store.logHistory).toEqual([]);
    expect(store.nextLogSeq).toBe(0);
    expect(store.stateHistory).toEqual([]);
    expect(store.turnCheckpoints).toEqual([]);
    expect(idbSetMany).toHaveBeenCalledWith([
      [GAME_KEY_PREFIX + "debug-import", importedState],
      [GAME_CHECKPOINTS_PREFIX + "debug-import", []],
    ], expect.anything());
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
      turnCheckpoints: [{ state: checkpoint, scope: mockLocalPosition(checkpoint).scope! }],
      localPosition: mockLocalPosition(oldState),
    });

    claimLocalInstallation(adapter);
    bindLocalGame(adapter, mockLocalPosition(oldState));
    let err: string | null = "not run";
    await act(async () => {
      err = await restoreGameState({ state: restoredState, scope: mockLocalPosition(restoredState).scope! }, { preserveCheckpoints: true });
    });

    const store = useGameStore.getState();
    expect(err).toBeNull();
    expect(adapter.undoToCheckpoint).toHaveBeenCalledWith({ state: restoredState, scope: mockLocalPosition(restoredState).scope }, "turnStart");
    expect(store.turnCheckpoints).toEqual([{ state: checkpoint, scope: mockLocalPosition(checkpoint).scope }]);
    expect(idbSetMany).toHaveBeenCalledWith([
      [GAME_KEY_PREFIX + "debug-checkpoint", restoredState],
      [GAME_CHECKPOINTS_PREFIX + "debug-checkpoint", [checkpoint]],
    ], expect.anything());
  });

  describe("checkpoint refusal messages", () => {
    let previousLanguage: string;

    beforeEach(async () => {
      previousLanguage = i18n.language;
      await i18n.changeLanguage("de");
    });

    afterEach(async () => {
      await i18n.changeLanguage(previousLanguage);
    });

    it("localizes an old debug point before rewinding or calling the adapter", async () => {
      const checkpoint = createMockState({ game_number: 1 });
      const current = createMockState({ game_number: 2 });
      const adapter = createMockAdapter(current);
      useGameStore.setState({ adapter, gameState: current, localPosition: mockLocalPosition(current) });
      const before = useGameStore.getState().rewindCount;

      await expect(restoreGameState({ state: checkpoint, scope: mockLocalPosition(checkpoint).scope! }, { preserveCheckpoints: true }))
        .resolves.toBe("Dieser Speicherpunkt gehört nicht zum aktuellen Spiel.");

      expect(adapter.restoreState).not.toHaveBeenCalled();
      expect(useGameStore.getState().rewindCount).toBe(before);
      expect(useGameStore.getState().gameState).toBe(current);
    });

    it("localizes a guarded refusal after the engine advances beyond the rendered game", async () => {
      const checkpoint = createMockState({ game_number: 1 });
      const current = createMockState({ game_number: 2 });
      const adapter = buildEngineAdapterMock(current, {
        mutateLocal: vi.fn(),
        undoToCheckpoint: vi.fn().mockRejectedValue(new AdapterError(
          AdapterErrorCode.STALE_ACTION,
          "undo_to_checkpoint refused: checkpoint is outside the active game",
          false,
        )),
      });
      useGameStore.setState({ adapter, gameState: checkpoint, localPosition: mockLocalPosition(checkpoint) });
      claimLocalInstallation(adapter);
      bindLocalGame(adapter, mockLocalPosition(checkpoint));

      await expect(restoreGameState({ state: checkpoint, scope: mockLocalPosition(checkpoint).scope! }, { preserveCheckpoints: true }))
        .resolves.toBe("Dieser Speicherpunkt gehört nicht zum aktuellen Spiel.");

      expect(adapter.undoToCheckpoint).toHaveBeenCalledWith({ state: checkpoint, scope: mockLocalPosition(checkpoint).scope }, "turnStart");
      expect(adapter.getSnapshot).toHaveBeenCalledOnce();
      expect(useGameStore.getState().gameState).toBe(current);
    });

    it("preserves an unrelated engine error when guarded restore was attempted", async () => {
      const checkpoint = createMockState();
      const message = "Missing card data for the checkpoint";
      const adapter = buildEngineAdapterMock(checkpoint, {
        undoToCheckpoint: vi.fn().mockRejectedValue(new Error(message)),
      });
      useGameStore.setState({ adapter, gameState: checkpoint, localPosition: mockLocalPosition(checkpoint) });

      await expect(restoreGameState({ state: checkpoint, scope: mockLocalPosition(checkpoint).scope! }, { preserveCheckpoints: true }))
        .resolves.toBe(message);

      expect(adapter.undoToCheckpoint).toHaveBeenCalledWith({ state: checkpoint, scope: mockLocalPosition(checkpoint).scope }, "turnStart");
      expect(adapter.getSnapshot).not.toHaveBeenCalled();
    });
  });

  it("returns the localized debug refusal for an installed completed game", async () => {
    const checkpoint = createMockState();
    const position = mockLocalPosition(checkpoint);
    const adapter = buildEngineAdapterMock(checkpoint, {
      undoToCheckpoint: vi.fn().mockResolvedValue({ status: "gameEnded" }),
    });
    useGameStore.setState({ adapter, gameState: checkpoint, localPosition: position });
    const before = useGameStore.getState().rewindCount;

    await expect(restoreGameState({ state: checkpoint, scope: position.scope! }, { preserveCheckpoints: true }))
      .resolves.toBe(i18n.t("game:debugPanel.checkpointOutsideActiveGame"));
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    expect(adapter.restoreState).not.toHaveBeenCalled();
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
    expect(useGameStore.getState().rewindCount).toBe(before);
    expect(useGameStore.getState().pendingUndoId).toBeNull();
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
