/**
 * A player on Auto-pass picks Normal: an explicit exit from the mode. The pick
 * must reach the engine even when the write is lost or refused on its way, and a
 * restored or continuing engine must then settle on Normal without a second click:
 *
 * - the engine fails under the write and a same-game recovery restores a trusted
 *   checkpoint that still holds the Auto-pass the player was leaving, in a new
 *   session;
 * - a shortcut offer opens after the write was handed off, so the engine refuses
 *   it (preferences are frozen while the offer is open), and the offer closes later.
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
  ViewerInteraction,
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
  let nextWrite: "apply" | "lose" | "refuse" = "apply";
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
      if (outcome === "refuse") throw new Error("preferences are frozen while a shortcut offer is open");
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
    holdNextWrite(outcome: "lose" | "refuse"): () => void {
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

const frozen = (preferencesFrozen: boolean) =>
  ({
    waitingForKind: { simultaneous: null, terminal: false, code: "shortcut", preferencesFrozen },
  }) as ViewerInteraction;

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

  it("is made good once the shortcut offer that refused it has closed", async () => {
    const engine = scriptedEngine();
    await connected(engine);

    // The offer opens after the write was handed off: the engine refuses it.
    const release = engine.holdNextWrite("refuse");
    act(() => selectPriorityMode("Standard"));
    await vi.advanceTimersByTimeAsync(0);
    useGameStore.setState({ viewerInteraction: frozen(true), engineCommitEpoch: 8 });
    release();
    await vi.runAllTimersAsync();
    expect(modeSends(engine.adapter)).toEqual(["Standard"]);
    expect(engine.modes[0]).toBe("AutoPass");

    // While it is open nothing more is sent.
    useGameStore.setState({ engineCommitEpoch: 9 });
    await vi.runAllTimersAsync();
    expect(modeSends(engine.adapter)).toEqual(["Standard"]);

    // The offer closes: the engine and the chip settle on Normal.
    useGameStore.setState({ viewerInteraction: frozen(false), engineCommitEpoch: 10 });
    await vi.runAllTimersAsync();
    expect(modeSends(engine.adapter)).toEqual(["Standard", "Standard"]);
    expect(engine.modes[0]).toBeUndefined();
    expect(effectivePriorityPassingMode()).toBe("Standard");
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
