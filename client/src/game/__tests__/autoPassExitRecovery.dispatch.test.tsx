/**
 * A player on Auto-pass picks Normal: an explicit exit from the mode. The pick
 * must reach the engine even when the write is lost on its way, and a restored
 * engine must then settle on Normal without a second click: the engine fails under
 * the write and a same-game recovery restores a trusted checkpoint that still holds
 * the Auto-pass the player was leaving, in a new session.
 *
 * An Auto-pass the player picked and lost never arms again, and one the player did
 * not leave is left alone. Runs the REAL dispatch queue and the REAL preference sync
 * against a scripted adapter, like `autoPassUndoPick.dispatch.test.tsx`.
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
import { nextGameSessionGeneration, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches } from "../dispatch";

const PASS: GameAction = { type: "PassPriority" };

/** An engine holding P0's Auto-pass, which applies the mode actions it is sent. */
function scriptedEngine() {
  const modes: Record<number, PriorityPassingMode> = { 0: "AutoPass" };
  // What the engine does with the next mode write it is sent.
  let nextWrite: "apply" | "lose" = "apply";
  let heldWrite: Promise<void> | null = null;
  const board = (): GameState =>
    buildGameState({
      waiting_for: buildPriorityWaitingFor(),
      active_player: 1,
      priority_player: 0,
      turn_number: 2,
      players: buildPlayers([{ id: 0, auto_pass_boundary: 1 }, 1]),
      priority_passing_modes: { ...modes },
    });
  const legal = buildLegalActionsResult({ actions: [PASS] });
  const adapter: EngineAdapter = {
    initialize: vi.fn().mockResolvedValue(undefined),
    initializeGame: vi.fn().mockResolvedValue({ events: [] } as SubmitResult),
    restoreState: vi.fn(),
    dispose: vi.fn(),
    submitAction: vi.fn(async (action: GameAction): Promise<SubmitResult> => {
      if (action.type !== "SetPriorityPassingMode") {
        return { events: [{ type: "LifeChanged", data: { player_id: 1, amount: -1 } }], log_entries: [] };
      }
      const outcome = nextWrite;
      nextWrite = "apply";
      if (heldWrite) await heldWrite;
      if (outcome === "apply") {
        if (action.data.mode === "Standard") delete modes[0];
        else modes[0] = action.data.mode;
      }
      return { events: [], log_entries: [] };
    }),
    getState: vi.fn(async () => board()),
    getLegalActions: vi.fn(async () => legal),
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => ({
      state: board(),
      legalResult: legal,
      seq: nextSnapshotSeq(),
    })),
  };
  return {
    adapter,
    modes,
    board,
    /** The next mode write waits until the returned function is called, then `outcome`. */
    holdNextWrite(outcome: "lose"): () => void {
      nextWrite = outcome;
      let release!: () => void;
      heldWrite = new Promise<void>((resolve) => { release = () => { heldWrite = null; resolve(); }; });
      return release;
    },
  };
}

const modeSends = (adapter: EngineAdapter) =>
  vi.mocked(adapter.submitAction).mock.calls.flatMap(([action]) =>
    action.type === "SetPriorityPassingMode" ? [action.data.mode] : [],
  );

describe("a Normal pick whose write the engine never took", () => {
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

  async function connected(
    engine: ReturnType<typeof scriptedEngine>,
    expected: PriorityPassingMode = "AutoPass",
  ): Promise<void> {
    const initial = engine.board();
    useGameStore.setState({
      gameId: null,
      gameMode: "ai",
      adapter: engine.adapter,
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
    expect(effectivePriorityPassingMode()).toBe(expected);
    vi.mocked(engine.adapter.submitAction).mockClear();
  }

  it("is made good after a same-game recovery restored a checkpoint that still holds the Auto-pass", async () => {
    const engine = scriptedEngine();
    await connected(engine);

    // The engine fails under the write; it never takes effect.
    const release = engine.holdNextWrite("lose");
    act(() => selectPriorityMode("Standard"));
    await vi.advanceTimersByTimeAsync(0);
    expect(modeSends(engine.adapter)).toEqual(["Standard"]);

    // The recovery restores the trusted checkpoint, which still holds the Auto-pass,
    // in a new session of the same game.
    useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: engine.board(),
      engineCommitEpoch: 7,
    });
    release();
    await vi.runAllTimersAsync();

    // The pick is sent again on the restored board, with no second click.
    expect(modeSends(engine.adapter)).toEqual(["Standard", "Standard"]);
    expect(engine.modes[0]).toBeUndefined();
    expect(effectivePriorityPassingMode()).toBe("Standard");
    expect(useGameStore.getState().priorityModeRequest).toBeNull();
  });

  it("is not made good over an Auto-pass the player picked afterwards", async () => {
    const engine = scriptedEngine();
    await connected(engine);

    const release = engine.holdNextWrite("lose");
    act(() => selectPriorityMode("Standard"));
    await vi.advanceTimersByTimeAsync(0);
    // The player picks Auto-pass again while the lost write is still out.
    act(() => selectPriorityMode("AutoPass"));
    useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: engine.board(),
      engineCommitEpoch: 7,
    });
    release();
    await vi.runAllTimersAsync();

    expect(modeSends(engine.adapter)).toEqual(["Standard"]);
    expect(engine.modes[0]).toBe("AutoPass");
  });

  it("does not arm a lost Auto-pass pick again after a recovery", async () => {
    const engine = scriptedEngine();
    delete engine.modes[0];
    await connected(engine, "Standard");

    const release = engine.holdNextWrite("lose");
    act(() => selectPriorityMode("AutoPass"));
    await vi.advanceTimersByTimeAsync(0);
    useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: engine.board(),
      engineCommitEpoch: 7,
    });
    release();
    await vi.runAllTimersAsync();

    expect(modeSends(engine.adapter).filter((mode) => mode === "AutoPass")).toEqual(["AutoPass"]);
    expect(engine.modes[0]).toBeUndefined();
  });

  it("leaves an Auto-pass the player never left alone after a recovery", async () => {
    const engine = scriptedEngine();
    await connected(engine);

    useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: engine.board(),
      engineCommitEpoch: 7,
    });
    await vi.runAllTimersAsync();

    expect(modeSends(engine.adapter)).toEqual([]);
    expect(engine.modes[0]).toBe("AutoPass");
  });
});
