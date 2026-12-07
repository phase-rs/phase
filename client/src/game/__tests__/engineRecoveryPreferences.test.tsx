import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameState, PhaseStop } from "../../adapter/types";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { buildGameState, buildPriorityWaitingFor } from "../../test/factories/gameStateFactory";
import { attemptStateRehydrate } from "../engineRecovery";
import { restoreGameState } from "../dispatch";

const idb = vi.hoisted(() => ({ records: new Map<string, unknown>() }));
vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn(async (key: string) => idb.records.get(key)),
  set: vi.fn().mockResolvedValue(undefined),
}));

const PRIORITY = buildPriorityWaitingFor({ data: { player: 0 } });

function board(turn: number): GameState {
  return buildGameState({ waiting_for: PRIORITY, turn_number: turn });
}

describe("a preference changed while a recovery runs", () => {
  beforeEach(() => {
    idb.records.clear();
    useGameStore.getState().reset();
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [], unCardActionsEnabled: false });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  });

  afterEach(() => cleanup());

  it("reaches the worker after a checkpoint restore, without toggling it again", async () => {
    const checkpoint = board(7);
    const sent: GameAction[] = [];
    let release!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    let restores = 0;
    const adapter = buildEngineAdapterMock(checkpoint, {
      submitAction: vi.fn(async (action: GameAction) => {
        sent.push(action);
        return { events: [] };
      }),
      // The recovery's restore stays pending; the checkpoint restore completes.
      restoreState: vi.fn(() => (++restores === 1 ? held : Promise.resolve())),
    });
    idb.records.set("phase-game:recovering", board(3));
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: board(5),
      waitingFor: PRIORITY,
      gameId: "recovering",
      gameSessionGeneration: 7001,
    });
    renderHook(() => useGameplayPreferencesSync());
    await vi.waitFor(() => expect(sent.some((a) => a.type === "SetPhaseStops")).toBe(true));
    sent.length = 0;

    const recovery = attemptStateRehydrate();
    await vi.waitFor(() => expect(adapter.restoreState).toHaveBeenCalledOnce());
    // Turned on while the recovery runs: the engine is not told yet.
    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    await vi.waitFor(() => expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl"));
    expect(sent).toEqual([]);

    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();

    await vi.waitFor(() => expect(sent).toContainEqual({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }));
    release();
    await recovery;
  });
});

describe("a preference the engine already holds before a checkpoint restore", () => {
  beforeEach(() => {
    idb.records.clear();
    useGameStore.getState().reset();
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [], unCardActionsEnabled: false });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  });

  afterEach(() => cleanup());

  it("is sent again when the restored checkpoint was saved without it", async () => {
    const sent: GameAction[] = [];
    const adapter = buildEngineAdapterMock(board(7), {
      submitAction: vi.fn(async (action: GameAction) => {
        sent.push(action);
        return { events: [] };
      }),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: board(5),
      waitingFor: PRIORITY,
      gameId: "already-sent",
      gameSessionGeneration: 7101,
    });
    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    renderHook(() => useGameplayPreferencesSync());
    await vi.waitFor(() => expect(sent).toContainEqual({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }));
    sent.length = 0;

    // The restore keeps the adapter and the generation; the checkpoint's engine
    // state holds the Standard mode it was saved with.
    await expect(restoreGameState(board(7), { preserveCheckpoints: true })).resolves.toBeNull();

    await vi.waitFor(() => expect(sent).toContainEqual({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }));
  });
});

describe("a phase stop changed before a checkpoint is loaded", () => {
  beforeEach(() => {
    idb.records.clear();
    useGameStore.getState().reset();
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [], unCardActionsEnabled: false });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  });

  afterEach(() => cleanup());

  it("ends up in the engine that loaded the checkpoint, without another toggle", async () => {
    // The mock engine keeps its stops in its own state and overwrites them
    // when a game is loaded, as the real one does.
    let engineStops: readonly PhaseStop[] = [];
    const checkpoint = board(7);
    const adapter = buildEngineAdapterMock(checkpoint, {
      submitAction: vi.fn(async (action: GameAction) => {
        if (action.type === "SetPhaseStops") engineStops = action.data.stops;
        return { events: [] };
      }),
      restoreState: vi.fn(async () => {
        engineStops = [];
      }),
    });
    useGameStore.setState({
      adapter,
      gameMode: "local",
      gameState: board(5),
      waitingFor: PRIORITY,
      gameId: "stops",
      gameSessionGeneration: 7201,
    });
    renderHook(() => useGameplayPreferencesSync());
    await vi.waitFor(() => expect(adapter.submitAction).toHaveBeenCalled());

    const stop: PhaseStop = { phase: "BeginCombat", scope: "AllTurns" };
    act(() => usePreferencesStore.getState().setPhaseStops([stop]));
    await vi.waitFor(() => expect(engineStops).toEqual([stop]));

    // The checkpoint was saved without the stop.
    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();

    await vi.waitFor(() => expect(engineStops).toEqual([stop]));
  });
});
