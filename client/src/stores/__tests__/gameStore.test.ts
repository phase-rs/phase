import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ActionRejection, EngineAdapter, GameEvent, GameLogEntry, LocalMutationResult, PersistedGameState, SubmitResult } from "../../adapter/types";
import { actionRejectionError, nextSnapshotSeq, persistedGameStateView } from "../../adapter/types";
import { loadCheckpoints, saveAuthoritativeGame, saveAuthoritativeGameStrict, saveOwnedLocalGame } from "../../services/gamePersistence";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { buildEngineAdapterMock, mockLocalPosition, setMockUndoWindow } from "../../test/factories/engineAdapterFactory";
import { MAX_UNDO_STEPS } from "../../constants/game";
import {
  buildGameState,
  buildStackEntry,
  waitingForFactory,
} from "../../test/factories/gameStateFactory";
import { dispatchAction, undoLastAction } from "../../game/dispatch";
import type { GameMode } from "../gameStore";
import {
  canExportAuthoritativeState,
  getLocalGameBinding,
  hasRemoteHumans,
  hasUndoableHistory,
  isAuthorityRemote,
  submitLocalMutation,
  useGameStore,
} from "../gameStore";

vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

describe("game mode classification", () => {
  // The two questions the old `isMultiplayerMode` answered with one bit:
  //   authority — does the authoritative engine state live off this client?
  //   company   — do humans on OTHER clients share this game?
  // `native-ai` (desktop solo vs the phase-server sidecar) is the mode where
  // they disagree, which is exactly what the merged predicate could not say.
  const EXPECTED: Record<GameMode, { authority: boolean; company: boolean }> = {
    "ai": { authority: false, company: false },
    "local": { authority: false, company: false },
    "native-ai": { authority: true, company: false },
    "online": { authority: true, company: true },
    "p2p-host": { authority: true, company: true },
    "p2p-join": { authority: true, company: true },
    "draft-match": { authority: true, company: true },
    "spectate": { authority: true, company: true },
  };

  it.each(Object.keys(EXPECTED) as GameMode[])(
    "classifies %s on both axes",
    (mode) => {
      expect(isAuthorityRemote(mode)).toBe(EXPECTED[mode].authority);
      expect(hasRemoteHumans(mode)).toBe(EXPECTED[mode].company);
    },
  );

  it("answers the two questions differently for native-ai", () => {
    // Non-vacuity: these two assertions are contradictory for ANY single
    // merged predicate. `isMultiplayerMode` — and equally the rejected
    // `isMultiplayerMode(mode) || mode === "native-ai"` shape — returns one
    // value for this input and therefore fails one of them whichever way it
    // answers. Only a genuine split can satisfy both.
    expect(isAuthorityRemote("native-ai")).toBe(true);
    expect(hasRemoteHumans("native-ai")).toBe(false);
  });

  it("treats hot-seat local as solo despite having two humans", () => {
    // The row a careless "solo means one human" reading gets wrong: two
    // humans share one client and one state, so there is no peer to desync.
    expect(hasRemoteHumans("local")).toBe(false);
    expect(isAuthorityRemote("local")).toBe(false);
  });

  it.each(["ai", "local", "native-ai", "p2p-host"] as GameMode[])(
    "allows authoritative bug reports when %s owns the state",
    (mode) => {
      expect(canExportAuthoritativeState(mode)).toBe(true);
    },
  );

  it.each(["online", "p2p-join", "draft-match", "spectate"] as GameMode[])(
    "blocks authoritative bug reports when %s only has a redacted view",
    (mode) => {
      expect(canExportAuthoritativeState(mode)).toBe(false);
    },
  );

  it("answers false to both for the pre-game null mode", () => {
    expect(isAuthorityRemote(null)).toBe(false);
    expect(hasRemoteHumans(null)).toBe(false);
  });
});

describe("gameStore", () => {
  beforeEach(() => {
    vi.mocked(saveAuthoritativeGame).mockClear();
    vi.mocked(saveAuthoritativeGameStrict).mockReset();
    vi.mocked(saveAuthoritativeGameStrict).mockResolvedValue(undefined);
    act(() => {
      useGameStore.setState({
        gameState: null,
        events: [],
        adapter: null,
        waitingFor: null,
        stateHistory: [],
      });
      useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
    });
  });

  it("initializes with null gameState", () => {
    const { gameState, adapter, waitingFor, stateHistory } =
      useGameStore.getState();
    expect(gameState).toBeNull();
    expect(adapter).toBeNull();
    expect(waitingFor).toBeNull();
    expect(stateHistory).toEqual([]);
  });

  it("initGame sets adapter and creates initial game state", async () => {
    const state = buildGameState();
    const adapter = buildEngineAdapterMock(state);

    await act(() => useGameStore.getState().initGame("test-id", adapter));

    const store = useGameStore.getState();
    expect(store.adapter).toBe(adapter);
    expect(store.gameState).toEqual(state);
    expect(store.waitingFor).toEqual(state.waiting_for);
    expect(adapter.initialize).toHaveBeenCalled();
  });

  it("commits a strict initial game only after persistence settles and detaches on failure", async () => {
    const state = buildGameState();
    const adapter = buildEngineAdapterMock(state);
    let settleWrite!: (error?: Error) => void;
    vi.mocked(saveAuthoritativeGameStrict).mockImplementation(() => new Promise((resolve, reject) => {
      settleWrite = (error) => error ? reject(error) : resolve();
    }));
    let settled = false;
    const pending = useGameStore.getState().initGame("strict", adapter, undefined, undefined, undefined, undefined, undefined, "strict");
    void pending.then(() => { settled = true; });
    await vi.waitFor(() => expect(saveAuthoritativeGameStrict).toHaveBeenCalledOnce());
    expect(saveAuthoritativeGameStrict).toHaveBeenCalledWith("strict", adapter, state);
    expect(useGameStore.getState().gameState).toBeNull();
    expect(settled).toBe(false);
    expect(saveAuthoritativeGame).not.toHaveBeenCalled();
    settleWrite();
    await act(async () => { await pending; });
    expect(useGameStore.getState().gameState).toEqual(state);
    expect(settled).toBe(true);

    act(() => useGameStore.setState({ gameState: null, adapter: null }));
    const original = new Error("IndexedDB initial write failed");
    const failed = useGameStore.getState().initGame("failed", adapter, undefined, undefined, undefined, undefined, undefined, "strict");
    await vi.waitFor(() => expect(saveAuthoritativeGameStrict).toHaveBeenCalledTimes(2));
    settleWrite(original);
    await expect(failed).rejects.toBe(original);
    expect(useGameStore.getState().gameState).toBeNull();
    expect(useGameStore.getState().adapter).toBeNull();
    expect(saveAuthoritativeGame).not.toHaveBeenCalled();
  });

  it("keeps ordinary initial games on the best-effort save path", async () => {
    const state = buildGameState();
    const adapter = buildEngineAdapterMock(state);
    await act(async () => { await useGameStore.getState().initGame("ordinary", adapter); });
    expect(useGameStore.getState().gameState).toEqual(state);
    expect(saveAuthoritativeGame).toHaveBeenCalledWith("ordinary", adapter, state);
    expect(saveAuthoritativeGameStrict).not.toHaveBeenCalled();
  });

  it("binds the adapter before initializeGame can publish an initial remote snapshot", async () => {
    const state = buildGameState();
    let adapterDuringInitialization: EngineAdapter | null = null;
    const adapter = buildEngineAdapterMock(state, {
      initializeGame: vi.fn(async () => {
        adapterDuringInitialization = useGameStore.getState().adapter;
        return { events: [] };
      }),
    });

    await act(() => useGameStore.getState().initGame("test-id", adapter));

    expect(adapterDuringInitialization).toBe(adapter);
  });

  it("dispatch calls adapter.submitAction and updates state", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const state2 = buildGameState({ turn_number: 2 });
    const events: GameEvent[] = [{ type: "PriorityPassed", data: { player_id: 0 } }];

    const adapter = buildEngineAdapterMock(state1);
    await act(() => useGameStore.getState().initGame("test-id", adapter));

    // Update mock for next calls
    adapter.submitAction.mockResolvedValue({ events });
    adapter.getState.mockResolvedValue(state2);

    await act(() => dispatchAction({ type: "PassPriority" }));

    const store = useGameStore.getState();
    expect(store.gameState).toEqual(state2);
    expect(store.events).toEqual(events);
    expect(adapter.submitAction).toHaveBeenCalledWith({ type: "PassPriority" }, 0);
  });

  describe("activation payment preference", () => {
    const activation = {
      type: "ActivateAbility",
      data: { source_id: 12, ability_index: 1 },
    } as const;

    beforeEach(() => {
      act(() => {
        usePreferencesStore.setState({ spellPaymentMode: "auto" });
        useUiStore.setState({ manualManaOverride: false });
      });
    });

    it("submits an activation under a saved manual preference as Manual", async () => {
      const adapter = buildEngineAdapterMock(buildGameState());
      await act(() => useGameStore.getState().initGame("test-id", adapter));
      adapter.submitAction.mockResolvedValue({ events: [] });
      act(() => usePreferencesStore.setState({ spellPaymentMode: "manual" }));

      await act(() => dispatchAction(activation));

      expect(adapter.submitAction).toHaveBeenCalledWith(
        {
          type: "ActivateAbility",
          data: { source_id: 12, ability_index: 1, payment_mode: { type: "Manual" } },
        },
        0,
      );
    });

    it("submits an activation as Manual when only the per-game override is on", async () => {
      const adapter = buildEngineAdapterMock(buildGameState());
      await act(() => useGameStore.getState().initGame("test-id", adapter));
      adapter.submitAction.mockResolvedValue({ events: [] });
      act(() => useUiStore.setState({ manualManaOverride: true }));

      await act(() => dispatchAction(activation));

      expect(adapter.submitAction).toHaveBeenCalledWith(
        {
          type: "ActivateAbility",
          data: { source_id: 12, ability_index: 1, payment_mode: { type: "Manual" } },
        },
        0,
      );
    });

    it("submits the offered activation unchanged under a saved auto preference", async () => {
      const adapter = buildEngineAdapterMock(buildGameState());
      await act(() => useGameStore.getState().initGame("test-id", adapter));
      adapter.submitAction.mockResolvedValue({ events: [] });

      await act(() => dispatchAction(activation));

      expect(adapter.submitAction).toHaveBeenCalledWith(activation, 0);
    });
  });

  it("surfaces a direct structured rejection at the first rendered related object", async () => {
    const state = buildGameState();
    const adapter = buildEngineAdapterMock(state);
    await act(() => useGameStore.getState().initGame("test-id", adapter));
    const first = document.createElement("div");
    first.dataset.objectId = "200";
    first.getBoundingClientRect = () => ({
      x: -20, y: 10, top: 10, right: 20, bottom: 50, left: -20, width: 40, height: 40,
      toJSON: () => ({}),
    });
    const second = document.createElement("div");
    second.dataset.objectId = "201";
    document.body.append(first, second);
    const rejection: ActionRejection = {
      code: "invalid_action",
      disposition: "invalid",
      message: "Engine error: ObjectId(200) must be blocked by 2 or more creatures",
      related_object_ids: [200, 201],
    };
    adapter.submitAction.mockRejectedValue(actionRejectionError(rejection));

    await expect(dispatchAction({ type: "PassPriority" })).rejects.toMatchObject({
      rejection,
    });

    expect(useAppNotificationStore.getState().notification).toEqual({
      title: "Action failed",
      description: rejection.message,
      anchor: { x: 192, y: 62, placement: "below" },
    });
    first.remove();
    second.remove();
  });

  it("silently drops a stale structured rejection", async () => {
    const state = buildGameState();
    const adapter = buildEngineAdapterMock(state);
    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.submitAction.mockRejectedValue(actionRejectionError({
      code: "stale_action",
      disposition: "stale",
      message: "This action is no longer current",
      related_object_ids: [200],
    }));

    await expect(dispatchAction({ type: "PassPriority" })).resolves.toBeUndefined();
    expect(useAppNotificationStore.getState().notification).toBeNull();
  });

  it("dispatch pushes the trusted pre-action envelope to stateHistory", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const state2 = buildGameState({ turn_number: 2 });
    // Rendered screen states are viewer projections the restore ingress
    // rejects — the checkpoint must be the engine-authored envelope captured
    // BEFORE the action submits, never the store's own gameState.
    const envelope = { state: state1, precast_shortcut_runtime: null };
    const exportPersistenceState = vi.fn().mockResolvedValue(JSON.stringify(envelope));
    const adapter = buildEngineAdapterMock(state1, { exportPersistenceState });

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.getState.mockResolvedValue(state2);

    await act(() => dispatchAction({ type: "PassPriority" }));

    expect(exportPersistenceState).toHaveBeenCalledOnce();
    expect(exportPersistenceState.mock.invocationCallOrder[0]).toBeLessThan(
      adapter.submitAction.mock.invocationCallOrder[0],
    );
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(useGameStore.getState().stateHistory[0]).toEqual({ state: envelope, scope: mockLocalPosition(state1).scope, undoWindow: 0, logSeq: 0 });
  });

  it("drops the old board and checkpoint when the session turns over mid-flight", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const state2 = buildGameState({ turn_number: 2 });
    let resolveExport!: (json: string) => void;
    const exportPromise = new Promise<string>((resolve) => {
      resolveExport = resolve;
    });
    const adapter = buildEngineAdapterMock(state1, {
      exportPersistenceState: vi.fn().mockReturnValue(exportPromise),
    });

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.getState.mockResolvedValue(state2);

    const inFlight = dispatchAction({ type: "PassPriority" });
    // Session turns over mid-capture: replacement adapter and generation.
    const newGame = buildGameState({ turn_number: 9 });
    const replacement = buildEngineAdapterMock(newGame);
    act(() => useGameStore.setState({ adapter: replacement, gameSessionGeneration: 999, gameState: newGame }));

    await act(async () => {
      resolveExport(JSON.stringify({ state: state1, precast_shortcut_runtime: null }));
      await inFlight;
    });

    expect(useGameStore.getState().stateHistory).toHaveLength(0);
    expect(useGameStore.getState().gameState).toBe(newGame);
  });

  it("a dispatch that finishes while engine recovery restores a save commits nothing", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const state2 = buildGameState({ turn_number: 2 });
    let finishSubmit!: (result: SubmitResult) => void;
    const adapter = buildEngineAdapterMock(state1, {
      submitAction: vi.fn(() => new Promise<SubmitResult>((resolve) => { finishSubmit = resolve; })),
    });
    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.getState.mockResolvedValue(state2);

    const inFlight = dispatchAction({ type: "PassPriority" });
    // Recovery starts under the same session; its own commit has not happened.
    act(() => useGameStore.setState({
      engineRecoverySession: useGameStore.getState().gameSessionGeneration,
    }));
    await act(async () => {
      finishSubmit({ events: [] });
      await inFlight;
    });

    expect(useGameStore.getState().gameState?.turn_number).toBe(1);
    expect(useGameStore.getState().stateHistory).toHaveLength(0);
  });

  it("an old session's stale-action recovery cannot commit into the replacement game", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const stale = actionRejectionError({
      code: "invalid_action",
      disposition: "stale",
      message: "Priority moved on",
      related_object_ids: [],
    });
    let rejectSubmit!: (err: unknown) => void;
    const adapter = buildEngineAdapterMock(state1, {
      submitAction: vi.fn(() => new Promise<SubmitResult>((_, reject) => { rejectSubmit = reject; })),
    });
    await act(() => useGameStore.getState().initGame("test-id", adapter));

    const inFlight = dispatchAction({ type: "PassPriority" });
    const newGame = buildGameState({ turn_number: 9 });
    const replacement = buildEngineAdapterMock(newGame);
    act(() => useGameStore.setState({ adapter: replacement, gameSessionGeneration: 999, gameState: newGame }));

    await act(async () => {
      rejectSubmit(stale);
      await inFlight;
    });

    expect(useGameStore.getState().gameState).toBe(newGame);
    expect(useGameStore.getState().adapter).toBe(replacement);
  });

  it("dispatch keeps a step taken with the stack non-empty while the Undo window stays open", async () => {
    // Whether a step can be undone is the engine's call (its Undo window), not
    // the stack's: tapping a land in response to a trigger is reversible.
    const triggerOnStack = buildStackEntry({
      id: 100,
      kind: {
        type: "TriggeredAbility",
        data: {
          source_id: 1,
          ability: { targets: [] },
        },
      },
    });
    const state1 = buildGameState({ turn_number: 1, stack: [triggerOnStack] });
    const state2 = buildGameState({ turn_number: 1, stack: [triggerOnStack] });
    const exportPersistenceState = vi.fn().mockResolvedValue(
      JSON.stringify({ state: state1, precast_shortcut_runtime: null }),
    );
    const adapter = buildEngineAdapterMock(state1, { exportPersistenceState });

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.getState.mockResolvedValue(state2);

    await act(() => dispatchAction({ type: "UntapLandForMana", data: { object_id: 10 } }));

    expect(exportPersistenceState).toHaveBeenCalledOnce();
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(hasUndoableHistory(useGameStore.getState())).toBe(true);
  });

  it("drops every step once an action closes the engine's Undo window", async () => {
    // Playing a land moves a card out of a hidden zone: the engine closes the
    // window, so neither this step nor any earlier one can be undone.
    const state1 = buildGameState({ turn_number: 1 });
    const state2 = buildGameState({ turn_number: 1 });
    const state3 = setMockUndoWindow(buildGameState({ turn_number: 1 }), 1);
    const exportPersistenceState = vi.fn().mockResolvedValue(
      JSON.stringify({ state: state1, precast_shortcut_runtime: null }),
    );
    const adapter = buildEngineAdapterMock(state1, { exportPersistenceState });

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.getState.mockResolvedValue(state2);
    await act(() => dispatchAction({ type: "UntapLandForMana", data: { object_id: 10 } }));
    expect(useGameStore.getState().stateHistory).toHaveLength(1);

    adapter.getState.mockResolvedValue(state3);
    await act(() =>
      dispatchAction({ type: "PlayLand", data: { object_id: 10, card_id: 1 } }),
    );

    expect(exportPersistenceState).toHaveBeenCalledTimes(2);
    expect(useGameStore.getState().stateHistory).toEqual([]);
    expect(hasUndoableHistory(useGameStore.getState())).toBe(false);
  });

  it("consecutive undos step back one reversible action at a time", async () => {
    const states = [1, 2, 3].map((step) => buildGameState({ turn_number: 1, priority_pass_count: step }));
    let current = states[0];
    const adapter = buildEngineAdapterMock(states[0], {
      exportPersistenceState: vi.fn(async () => JSON.stringify({ state: current, precast_shortcut_runtime: null })),
    });
    adapter.getState.mockImplementation(async () => current);
    adapter.restoreState.mockImplementation((restored: PersistedGameState) => {
      current = persistedGameStateView(restored);
    });
    await act(() => useGameStore.getState().initGame("test-id", adapter));

    for (const next of states.slice(1)) {
      adapter.submitAction.mockImplementationOnce(async () => {
        current = next;
        return { events: [] };
      });
      await act(() => dispatchAction({ type: "UntapLandForMana", data: { object_id: 10 } }));
    }
    expect(useGameStore.getState().stateHistory).toHaveLength(2);

    await act(() => undoLastAction());
    expect(useGameStore.getState().gameState?.priority_pass_count).toBe(2);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);

    await act(() => undoLastAction());
    expect(useGameStore.getState().gameState?.priority_pass_count).toBe(1);
    expect(useGameStore.getState().stateHistory).toHaveLength(0);
    expect(hasUndoableHistory(useGameStore.getState())).toBe(false);
  });

  it("an undo the engine refuses for a closed window clears the ring and keeps the game", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const adapter = buildEngineAdapterMock(state1, {
      undoToCheckpoint: vi.fn().mockResolvedValue({ status: "windowClosed" }),
    });
    await act(() => useGameStore.getState().initGame("test-id", adapter));
    act(() => {
      useGameStore.setState({
        stateHistory: [{ state: state1, scope: mockLocalPosition(state1).scope!, undoWindow: 0, logSeq: 0 }],
      });
    });

    await act(() => undoLastAction());

    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    expect(adapter.restoreState).not.toHaveBeenCalled();
    expect(useGameStore.getState().stateHistory).toEqual([]);
    expect(useGameStore.getState().gameState).toBe(state1);
  });

  it("undo restores previous state from stateHistory", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const state2 = buildGameState({ turn_number: 2 });
    const envelope = { state: state1, precast_shortcut_runtime: null };
    const adapter = buildEngineAdapterMock(state1, {
      exportPersistenceState: vi.fn().mockResolvedValue(JSON.stringify(envelope)),
    });
    // Model a real engine: `restoreState` actually rewinds it, so the read that
    // follows returns the restored state. `undoLastAction` commits the snapshot's own
    // post-restore state (post-restore, the engine is the source of truth and
    // both halves of the pair must come from it), so a mock whose reads ignored
    // `restoreState` would be lying about the engine.
    adapter.restoreState.mockImplementation((restored: PersistedGameState) => {
      adapter.getState.mockResolvedValue(persistedGameStateView(restored));
    });

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.getState.mockResolvedValue(state2);

    await act(() => dispatchAction({ type: "PassPriority" }));
    expect(useGameStore.getState().gameState?.turn_number).toBe(2);

    await act(() => undoLastAction());

    const store = useGameStore.getState();
    expect(store.gameState?.turn_number).toBe(1);
    expect(store.stateHistory).toHaveLength(0);
    expect(store.events).toEqual([]);
    expect(adapter.undoToCheckpoint).toHaveBeenCalledWith(expect.objectContaining({ state: envelope, scope: mockLocalPosition(state1).scope }));
  });

  it("undo calls adapter.restoreState with previous state", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const state2 = buildGameState({ turn_number: 2 });
    const envelope = { state: state1, precast_shortcut_runtime: null };
    const adapter = buildEngineAdapterMock(state1, {
      exportPersistenceState: vi.fn().mockResolvedValue(JSON.stringify(envelope)),
    });

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.getState.mockResolvedValue(state2);

    await act(() => dispatchAction({ type: "PassPriority" }));

    act(() => undoLastAction());

    expect(adapter.restoreState).toHaveBeenCalledOnce();
    expect(adapter.undoToCheckpoint).toHaveBeenCalledWith(expect.objectContaining({ state: envelope, scope: mockLocalPosition(state1).scope }));
  });

  // Once the game has ended (CR 104.1) it is not rewound, as the engine refuses
  // a takeback then (`game/takeback.rs`) — not by the HUD button, which
  // reviewing the board leaves clickable, nor by the `Z` shortcut. The case
  // above is the paired positive: the same checkpointed pass mid-game undoes.
  it("undo does not rewind a finished game", async () => {
    const state1 = buildGameState({ turn_number: 1 });
    const finished = buildGameState({
      turn_number: 2,
      waiting_for: waitingForFactory.gameOver(1).build(),
    });
    const envelope = { state: state1, precast_shortcut_runtime: null };
    const adapter = buildEngineAdapterMock(state1, {
      exportPersistenceState: vi.fn().mockResolvedValue(JSON.stringify(envelope)),
    });

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    adapter.getState.mockResolvedValue(finished);
    await act(() => dispatchAction({ type: "PassPriority" }));

    expect(useGameStore.getState().waitingFor?.type).toBe("GameOver");
    expect(useGameStore.getState().stateHistory).toHaveLength(0);
    // Even a retained old ring must not make the finished scope undoable.
    useGameStore.setState({ stateHistory: [{ state: envelope, scope: mockLocalPosition(state1).scope!, undoWindow: 0, logSeq: 0 }] });

    await act(() => undoLastAction());

    expect(adapter.undoToCheckpoint).not.toHaveBeenCalled();
    expect(useGameStore.getState().waitingFor?.type).toBe("GameOver");
  });

  it("undo with no adapter does nothing", () => {
    // Set stateHistory but no adapter
    act(() => {
      useGameStore.setState({
        stateHistory: [{ state: buildGameState(), scope: "test-scope", undoWindow: 0, logSeq: 0 }],
        adapter: null,
      });
    });
    act(() => undoLastAction());
    // Should not crash; stateHistory unchanged
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
  });

  it("undo is unavailable when stateHistory is empty", async () => {
    const state = buildGameState();
    const adapter = buildEngineAdapterMock(state);
    await act(() => useGameStore.getState().initGame("test-id", adapter));

    act(() => undoLastAction());
    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("limits stateHistory to MAX_UNDO_STEPS entries", async () => {
    const states = Array.from({ length: MAX_UNDO_STEPS + 2 }, (_, i) =>
      buildGameState({ turn_number: 1, priority_pass_count: i }),
    );
    const adapter = buildEngineAdapterMock(states[0], {
      exportPersistenceState: vi.fn().mockResolvedValue(
        JSON.stringify({ state: states[0], precast_shortcut_runtime: null }),
      ),
    });

    await act(() => useGameStore.getState().initGame("test-id", adapter));

    for (let i = 1; i < states.length; i++) {
      adapter.getState.mockResolvedValue(states[i]);
      await act(() =>
        dispatchAction({ type: "UntapLandForMana", data: { object_id: 10 } }),
      );
    }

    expect(useGameStore.getState().stateHistory).toHaveLength(MAX_UNDO_STEPS);
  });

  it("dispatch does not push to stateHistory in multiplayer", async () => {
    // Authoritative state lives on the wire in multiplayer, so undo is
    // suppressed — rewinding a single client's view would desync.
    const state1 = buildGameState({ turn_number: 1 });
    const state2 = buildGameState({ turn_number: 2 });
    const exportPersistenceState = vi.fn().mockResolvedValue("{}");
    const adapter = buildEngineAdapterMock(state1, { exportPersistenceState });

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    act(() => useGameStore.getState().setGameMode("online"));
    adapter.getState.mockResolvedValue(state2);

    await act(() => dispatchAction({ type: "PassPriority" }));

    expect(useGameStore.getState().stateHistory).toHaveLength(0);
    expect(exportPersistenceState).not.toHaveBeenCalled();
  });

  it("undo is a no-op in multiplayer even if stateHistory is non-empty", async () => {
    // Defense-in-depth: setGameMode after history was populated would be
    // unusual, but the guard must still hold.
    const state1 = buildGameState({ turn_number: 1 });
    const adapter = buildEngineAdapterMock(state1);

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    act(() => {
      useGameStore.setState({ stateHistory: [{ state: state1, scope: mockLocalPosition(state1).scope!, undoWindow: 0, logSeq: 0 }], gameMode: "p2p-host" });
    });

    await act(() => undoLastAction());

    // History untouched; restoreState never invoked.
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("undo is a no-op for native-ai, whose authority is the sidecar", async () => {
    // Regression guard for the predicate split: `native-ai` is solo but
    // wire-authoritative, so the rename must NOT have leaked client-side
    // rewind into it. `WebSocketAdapter.restoreState` throws on this
    // transport, so a leak here would surface as a thrown adapter call.
    const state1 = buildGameState({ turn_number: 1 });
    const adapter = buildEngineAdapterMock(state1);

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    act(() => {
      useGameStore.setState({ stateHistory: [{ state: state1, scope: mockLocalPosition(state1).scope!, undoWindow: 0, logSeq: 0 }], gameMode: "native-ai" });
    });

    await act(() => undoLastAction());

    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(adapter.restoreState).not.toHaveBeenCalled();
  });

  it("reset clears all state", async () => {
    const state = buildGameState();
    const adapter = buildEngineAdapterMock(state);

    await act(() => useGameStore.getState().initGame("test-id", adapter));
    act(() => useGameStore.getState().reset());

    const store = useGameStore.getState();
    expect(store.gameState).toBeNull();
    expect(store.adapter).toBeNull();
    expect(store.stateHistory).toEqual([]);
    expect(adapter.dispose).toHaveBeenCalled();
  });
});

describe("resuming local match checkpoints", () => {
  it.each(["InGame", "BetweenGames"] as const)("retires legacy game-one turn points on %s resume", async (match_phase) => {
    useGameStore.getState().reset();
    const oldRaw = buildGameState();
    delete oldRaw.game_number;
    delete oldRaw.match_phase;
    const oldEnvelope = { state: { ...oldRaw } };
    const next = buildGameState({ game_number: 2, match_phase, match_score: { p0_wins: 1, p1_wins: 0, draws: 0 } });
    const current = { state: buildGameState({ game_number: 2, match_phase: "InGame" }) };
    const eligible = match_phase === "InGame" ? [2] : [];
    const adapter = buildEngineAdapterMock(next, {
      mutateLocal: vi.fn(),
      resumeLocalGame: async () => ({
        kind: "installed",
        result: {
          snapshot: await adapter.getSnapshot(),
          presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
          eligible,
          persistence: { kind: "captured", captured: { state: next } },
        },
      }),
    });
    vi.mocked(loadCheckpoints).mockResolvedValueOnce([oldRaw, oldEnvelope, current]);

    await act(() => useGameStore.getState().resumeGame("match-resume", adapter, { state: next }));

    expect(useGameStore.getState().gameState?.match_score?.p0_wins).toBe(1);
    const pruned = match_phase === "InGame" ? [current] : [];
    expect(useGameStore.getState().turnCheckpoints).toEqual(
      pruned.map((state) => ({ state, scope: mockLocalPosition(next).scope })),
    );
    expect(saveOwnedLocalGame).toHaveBeenLastCalledWith(
      "match-resume", { state: next }, expect.any(Function), pruned, getLocalGameBinding()!.retirement.signal,
    );
  });
});


describe("owned local save versus a physical rejection", () => {
  it.each(["equal", "changed", "unavailable"] as const)(
    "releases a held write only after an %s disposition",
    async (disposition) => {
      useGameStore.getState().reset();
      const initial = buildGameState({ turn_number: 1 });
      const advanced = buildGameState({ turn_number: 2 });
      const before = mockLocalPosition(initial);
      const after = mockLocalPosition(advanced);
      let releaseRejection!: () => void;
      let markOlderWriteBlocked!: () => void;
      const olderWriteBlocked = new Promise<void>((resolve) => { markOlderWriteBlocked = resolve; });
      const heldRejection = new Promise<void>((resolve) => { releaseRejection = resolve; });
      let allowWriteGate!: () => void;
      const gate = new Promise<void>((resolve) => { allowWriteGate = resolve; });
      const submitted = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
      const adapter = buildEngineAdapterMock(initial, {
        mutateLocal: submitted,
        captureLocalCheckpoint: vi.fn().mockResolvedValue({ kind: "captured", context: after, state: { state: advanced } }),
        resumeLocalGame: vi.fn().mockImplementation(async () => ({
          kind: "installed",
          result: {
            snapshot: await adapter.getSnapshot(),
            presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
            eligible: [], persistence: { kind: "skipped" },
          },
        })),
      });
      await useGameStore.getState().resumeGame("write-vs-rejection", adapter, { state: initial });
      const binding = getLocalGameBinding();
      expect(binding?.position?.position).toBe(before.position);
      if (!binding) throw new Error("Expected an owned position");

      adapter.getState.mockResolvedValue(advanced);
      const pair = await adapter.getSnapshot();
      const good: LocalMutationResult = {
        kind: "completed", before, after,
        outcome: { status: "applied", result: { events: [], log_entries: [] } },
        pair: { kind: "read", snapshot: pair },
      };
      const rejected: LocalMutationResult = {
        kind: "completed", before: after,
        after: disposition === "equal" ? after
          : disposition === "changed" ? { ...after, position: "after-an-entry-repair" }
          : null,
        outcome: { status: "rejected", rejection: {
          code: "invalid_interaction_response", disposition: "invalid", message: "Rejected", related_object_ids: [],
        } },
      };
      submitted.mockImplementationOnce(async (_request, admission) => {
        admission.posted();
        admission.settled(good);
        return good;
      }).mockImplementationOnce(async (_request, admission) => {
        admission.posted();
        await heldRejection;
        admission.settled(rejected);
        return rejected;
      });

      vi.mocked(saveOwnedLocalGame).mockClear();
      const writes = vi.fn();
      vi.mocked(saveOwnedLocalGame).mockImplementationOnce(async (_gameId, bytes, ownsWrite) => {
        await gate;
        const valid = ownsWrite();
        if (valid) writes(bytes);
        markOlderWriteBlocked();
        return valid;
      }).mockImplementationOnce(async (_gameId, bytes, ownsWrite) => {
        const valid = ownsWrite();
        if (valid) writes(bytes);
        return valid;
      });
      await dispatchAction({ type: "PassPriority" });
      expect(saveOwnedLocalGame).toHaveBeenCalledOnce();
      const rival = submitLocalMutation(binding, {
        kind: "contest", nowMs: 50, aiPlayers: [], awayPlayers: [], clicks: [],
      });
      allowWriteGate();
      await olderWriteBlocked;
      expect(writes).not.toHaveBeenCalled();
      releaseRejection();
      await rival;
      if (disposition === "equal") {
        expect(writes).toHaveBeenCalledExactlyOnceWith({ state: advanced });
        expect(binding.trusted?.context).toEqual(after);
      } else {
        expect(writes).not.toHaveBeenCalled();
        expect(binding.trusted).toBeUndefined();
      }
      expect(useGameStore.getState().eventHistory).toEqual([]);
      vi.mocked(saveOwnedLocalGame).mockReset();
      vi.mocked(saveOwnedLocalGame).mockResolvedValue(true);
    },
  );
});

describe("proved ordinary local delivery", () => {
  async function startOwnedDelivery() {
    useGameStore.getState().reset();
    const initial = buildGameState({ turn_number: 1 });
    const mutate = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
    const adapter = buildEngineAdapterMock(initial, {
      mutateLocal: mutate,
      resumeLocalGame: vi.fn().mockImplementation(async () => ({
        kind: "installed",
        result: {
          snapshot: await adapter.getSnapshot(),
          presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
          eligible: [], persistence: { kind: "skipped" },
        },
      })),
    });
    await useGameStore.getState().resumeGame("ordered-owned-delivery", adapter, { state: initial });
    const binding = getLocalGameBinding();
    if (!binding?.position) throw new Error("Expected an installed typed binding");
    adapter.getSnapshot.mockClear();
    return { adapter, mutate, binding, before: binding.position, initial };
  }

  it("saves each delivered position without materializing trusted state", async () => {
    const { adapter, mutate, before, initial } = await startOwnedDelivery();
    const legalResult = await adapter.getLegalActions();
    const saves = vi.mocked(saveOwnedLocalGame).mockClear();
    const payloads: string[] = [];
    let reads = 0;
    let position = before;
    for (const revision of [1, 2, 3]) {
      const after = { ...before, position: `ordinary-${revision}` };
      const state = { ...initial, rng_seed: revision };
      const json = JSON.stringify({ state });
      payloads.push(json);
      const capture = {
        kind: "captured" as const, context: after, json,
        get state() { reads++; return { state }; },
      };
      adapter.captureLocalCheckpoint.mockResolvedValueOnce(capture);
      mutate.mockImplementationOnce(async (_request, admission) => {
        admission.posted();
        const receipt: LocalMutationResult = {
          kind: "completed", before: position, after,
          outcome: { status: "applied", result: { events: [], log_entries: [] } },
          pair: { kind: "read", snapshot: { state, localPosition: after, legalResult, seq: nextSnapshotSeq() } },
        };
        admission.settled(receipt);
        return receipt;
      });
      await dispatchAction({ type: "SetPhaseStops", data: { stops: [] } });
      position = after;
    }
    expect(reads).toBe(0);
    expect(saves.mock.calls.map(([, payload]) => payload)).toEqual(payloads);
  });

  it("refreshes the exact advancing rejection pair without publishing fake sidecars", async () => {
    const { adapter, mutate, before, binding, initial } = await startOwnedDelivery();
    const state = { ...initial, waiting_for: waitingForFactory.priority(1).build() };
    const after = { ...before, position: "entry-repaired-position" };
    adapter.getSnapshot.mockResolvedValueOnce({
      state, localPosition: after, legalResult: await adapter.getLegalActions(), seq: nextSnapshotSeq(),
    });
    mutate.mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      const rejected: LocalMutationResult = {
        kind: "completed", before, after, outcome: { status: "rejected", rejection: {
          code: "invalid_interaction_response", disposition: "invalid", message: "Rejected after repair", related_object_ids: [],
        } },
      };
      admission.settled(rejected);
      return rejected;
    });
    await expect(dispatchAction({ type: "PassPriority" })).rejects.toThrow("Rejected after repair");
    expect(adapter.getSnapshot).toHaveBeenCalledOnce();
    const current = useGameStore.getState();
    expect(current.localPosition).toEqual(after);
    expect(current.waitingFor).toEqual(state.waiting_for);
    expect(current.eventHistory).toEqual([]);
    // The queue's own failure report is the only line.
    expect(current.logHistory.map((entry) => entry.category)).toEqual(["Debug"]);
    expect(binding.delivery).toEqual([]);
  });

  it("applies the second checkpoint at its own ordinal log offset", async () => {
    const { adapter, mutate, before, binding, initial } = await startOwnedDelivery();
    if (!before.scope) throw new Error("Expected an active game scope");
    useGameStore.setState({ nextLogSeq: 40 });
    const first = { ...before, position: "first-delivery" };
    const final = { ...before, position: "second-delivery" };
    const log = (value: string): GameLogEntry => ({
      seq: 0, turn: 1, phase: "PreCombatMain", category: "Stack", segments: [{ type: "Text", value }],
      presentation: { importance: "Essential", tone: "Neutral", boundary: "None", visibility: "Public" },
    });
    const checkpoint = { scope: before.scope, state: { state: initial }, undoWindow: 0 };
    const legalResult = await adapter.getLegalActions();
    const pair = { state: initial, localPosition: final, legalResult, seq: nextSnapshotSeq() };
    const firstLog = log("preceding action in the same delivery");
    const secondLog = log("the checkpointed action");
    mutate.mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      const result: LocalMutationResult = {
        kind: "completed", before, after: first,
        outcome: { status: "applied", result: { events: [], log_entries: [firstLog] } },
      };
      admission.settled(result);
      return result;
    }).mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      const result: LocalMutationResult = {
        kind: "completed", before: first, after: final, checkpoint, pair: { kind: "read", snapshot: pair },
        outcome: { status: "applied", result: { events: [], log_entries: [secondLog] } },
      };
      admission.settled(result);
      return result;
    });
    await submitLocalMutation(binding, {
      kind: "action", actor: 0, action: { type: "SetPhaseStops", data: { stops: [] } },
    });
    expect(useGameStore.getState().logHistory).toEqual([]);
    await dispatchAction({ type: "PassPriority" });
    expect(useGameStore.getState().localPosition).toEqual(final);
    expect(useGameStore.getState().logHistory).toEqual([{ ...firstLog, seq: 40 }, { ...secondLog, seq: 41 }]);
    expect(useGameStore.getState().stateHistory).toEqual([{ ...checkpoint, logSeq: 41 }]);
  });
});

describe("the mode a loaded Auto-pass gives back", () => {
  const onAutoPass = (returns?: string, overrides: Parameters<typeof buildGameState>[0] = {}) =>
    buildGameState({
      priority_passing_modes: { 0: "AutoPass" },
      ...(returns ? { priority_passing_returns: { 0: returns } } : {}),
      ...overrides,
    } as Parameters<typeof buildGameState>[0]);

  type Load = (state: ReturnType<typeof buildGameState>) => Promise<unknown>;
  const loads: [string, Load][] = [
    ["a new or rejoined game", (state) =>
      useGameStore.getState().initGame("loaded", buildEngineAdapterMock(state))],
    ["a resumed local game", (state) => {
      const adapter = buildEngineAdapterMock(state, {
        mutateLocal: vi.fn(),
        resumeLocalGame: async () => ({
          kind: "installed",
          result: {
            snapshot: await adapter.getSnapshot(),
            presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
            eligible: [],
            persistence: { kind: "captured", captured: { state } },
          },
        }),
      });
      return useGameStore.getState().resumeGame("loaded", adapter, { state });
    }],
    ["a resumed P2P host", (state) =>
      useGameStore.getState().resumeP2PHost("loaded", buildEngineAdapterMock(state))],
    ["a resumed native solo game", (state) =>
      useGameStore.getState().resumeNativeSolo("loaded", buildEngineAdapterMock(state))],
  ];

  beforeEach(() => {
    useGameStore.getState().reset();
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  });

  it.each(loads)("is the saved preference after loading %s", async (_name, load) => {
    await act(async () => { await load(onAutoPass("FullControl")); });

    expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");
  });

  it("replaces a game id written ahead of the board, over another game's retained board", async () => {
    useGameStore.setState({ gameId: "loaded", gameState: buildGameState() });
    await act(async () => { await loads[1][1](onAutoPass("FullControl")); });

    expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");
  });

  it.each([
    ["holds no return entry", onAutoPass(), "Standard"],
    ["holds a value that is not a standing mode", onAutoPass("Nonsense"), "Standard"],
    ["is not on Auto-pass", buildGameState(), "SkipLowUseWindows"],
    ["is over", onAutoPass("FullControl", { waiting_for: { type: "GameOver", data: { winner: 0 } } }), "SkipLowUseWindows"],
  ])("follows a loaded board that %s", async (_name, state, expected) => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    await act(async () => { await loads[3][1](state); });

    expect(usePreferencesStore.getState().priorityPassingMode).toBe(expected);
  });

  it("leaves a mode picked while the game was loading", async () => {
    const adapter = buildEngineAdapterMock(onAutoPass("FullControl"), {
      initialize: vi.fn(async () => {
        usePreferencesStore.getState().setPriorityPassingMode("SkipLowUseWindows");
      }),
    });
    await act(async () => { await useGameStore.getState().resumeNativeSolo("loaded", adapter); });

    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("SkipLowUseWindows");
  });

  it("leaves the profile when a resumed save runs itself to the end of the game", async () => {
    const saved = onAutoPass("FullControl");
    const over = buildGameState({ waiting_for: { type: "GameOver", data: { winner: 0 } } });
    const adapter = buildEngineAdapterMock(over, {
      mutateLocal: vi.fn(),
      resumeLocalGame: async () => ({
        kind: "installed",
        result: {
          snapshot: await adapter.getSnapshot(),
          presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
          eligible: [],
          persistence: { kind: "captured", captured: { state: over } },
        },
      }),
    });
    await act(async () => { await useGameStore.getState().resumeGame("loaded", adapter, { state: saved }); });

    expect(useGameStore.getState().gameState?.waiting_for.type).toBe("GameOver");
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it("leaves a mode picked again while the game was loading", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    const adapter = buildEngineAdapterMock(onAutoPass("FullControl"), {
      initialize: vi.fn(async () => {
        // Changed and changed back: the value is the one the load began with.
        const { setPriorityPassingMode } = usePreferencesStore.getState();
        setPriorityPassingMode("SkipLowUseWindows");
        setPriorityPassingMode("Standard");
      }),
    });
    await act(async () => { await useGameStore.getState().resumeNativeSolo("loaded", adapter); });

    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it("completes the load and keeps the mode when the preference cannot be stored", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    const write = localStorage.setItem.bind(localStorage);
    const full = vi.spyOn(localStorage, "setItem").mockImplementation((key, value) => {
      if (key === "phase-preferences") throw new DOMException("full", "QuotaExceededError");
      write(key, value);
    });
    const warned = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await act(async () => { await loads[1][1](onAutoPass("FullControl")); });
      expect(warned).toHaveBeenCalled();
    } finally {
      full.mockRestore();
      warned.mockRestore();
    }

    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");
  });

  it("is not read again from a later board of the same game", async () => {
    await act(async () => { await loads[3][1](onAutoPass("FullControl")); });
    usePreferencesStore.getState().setPriorityPassingMode("SkipLowUseWindows");

    act(() => {
      useGameStore.getState().commitEngineSnapshot({
        state: onAutoPass("FullControl"),
        legalResult: { actions: [], autoPassRecommended: false },
        seq: nextSnapshotSeq(),
      });
    });

    expect(usePreferencesStore.getState().priorityPassingMode).toBe("SkipLowUseWindows");
  });
});
