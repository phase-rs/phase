import { cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameState } from "../../adapter/types";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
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
    useUiStore.setState({ fullControl: false });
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
    useUiStore.setState({ fullControl: true });
    await vi.waitFor(() => expect(useUiStore.getState().fullControl).toBe(true));
    expect(sent).toEqual([]);

    await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();

    await vi.waitFor(() => expect(sent).toContainEqual({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }));
    release();
    await recovery;
  });
});
