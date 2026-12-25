import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../adapter/types";
import { normalizeEventsWithCollected } from "../../animation/eventNormalizer";
import { useAnimationStore } from "../../stores/animationStore";
import { dispatchActionWithOutcome } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { useGameDispatch } from "../useGameDispatch";

const mockPlaySfxForStep = vi.hoisted(() => vi.fn());

vi.mock("../../audio/AudioManager", () => ({
  audioManager: {
    playSfxForStep: mockPlaySfxForStep,
    playStinger: vi.fn(),
    stopMusic: vi.fn(),
  },
}));

// Mock the normalizer
vi.mock("../../animation/eventNormalizer", () => ({
  normalizeEventsWithCollected: vi.fn((events: GameEvent[]) => ({
    steps: events.length > 0
      ? [{ effects: [{ event: { type: "DamageDealt", data: { source_id: 1, target: { Object: 2 }, amount: 3 } }, duration: 100 }], duration: 100 }]
      : [],
    collected: [],
  })),
}));

const mockEvents: GameEvent[] = [
  { type: "DamageDealt", data: { amount: 3, source_id: 1, target: { Object: 2 } } } as unknown as GameEvent,
];

const mockState = buildGameState({
  waiting_for: buildPriorityWaitingFor(),
  stack: [],
});

const mockAdapter = buildEngineAdapterMock(mockState, {
  submitAction: vi.fn().mockResolvedValue({ events: mockEvents }),
  getState: vi.fn().mockResolvedValue(mockState),
});

describe("useGameDispatch", () => {
  beforeEach(() => {
    vi.useFakeTimers();

    // Set up gameStore with a mock adapter and initial state
    useGameStore.setState({
      adapter: mockAdapter,
      gameState: buildGameState({ waiting_for: buildPriorityWaitingFor(), stack: [] }),
      events: [],
      eventHistory: [],
      stateHistory: [],
      waitingFor: null,
    });

    useAnimationStore.getState().clearQueue();
    usePreferencesStore.setState({ animationSpeedMultiplier: 1.0 });

    vi.clearAllMocks();
    // One event list per reply, as an adapter parses them; the store records a list once.
    mockAdapter.submitAction.mockImplementation(async () => ({ events: [...mockEvents] }));
    mockAdapter.getState.mockResolvedValue(mockState);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("calls adapter.submitAction with the action", async () => {
    const { result } = renderHook(() => useGameDispatch());
    const action = { type: "PassPriority" as const };

    await act(async () => {
      const promise = result.current(action);
      await vi.runAllTimersAsync();
      await promise;
    });

    // `dispatchAction` defaults actor to `getPlayerId()` (= 0 in local/AI
    // mode) — authenticated identity is required by the engine guard.
    expect(mockAdapter.submitAction).toHaveBeenCalledWith(action, 0);
  });

  it("defers state update until after animation duration", async () => {
    const { result } = renderHook(() => useGameDispatch());
    const action = { type: "PassPriority" as const };

    let resolved = false;
    await act(async () => {
      const promise = result.current(action).then(() => {
        resolved = true;
      });

      // submitAction resolves immediately, but state update waits for animation
      await vi.advanceTimersByTimeAsync(50);
      // Animation is 100ms at normal speed, so not resolved yet at 50ms
      expect(resolved).toBe(false);

      await vi.advanceTimersByTimeAsync(60);
      await promise;
      expect(resolved).toBe(true);
    });

    // State should be updated now
    expect(useGameStore.getState().gameState).toBe(mockState);
  });

  it("skips animation wait when speed is instant", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });

    const { result } = renderHook(() => useGameDispatch());
    const action = { type: "PassPriority" as const };

    await act(async () => {
      await result.current(action);
    });

    // State should be updated immediately (no timer needed)
    expect(useGameStore.getState().gameState).toBe(mockState);
    expect(useAnimationStore.getState().queue).toHaveLength(0);
  });

  it("serializes rapid dispatches", async () => {
    const { result } = renderHook(() => useGameDispatch());
    // Use two structurally distinct actions so the in-flight dedup
    // (which short-circuits identical rapid dispatches) doesn't drop the
    // second one — we want to verify queueing, not deduplication.
    const action1 = { type: "PassPriority" as const };
    const action2 = { type: "CancelAutoPass" as const };

    const callOrder: number[] = [];
    mockAdapter.submitAction
      .mockImplementationOnce(async () => {
        callOrder.push(1);
        return { events: mockEvents };
      })
      .mockImplementationOnce(async () => {
        callOrder.push(2);
        return { events: mockEvents };
      });
    mockAdapter.getLegalActions.mockResolvedValue(
      buildLegalActionsResult({ actions: [action2] }),
    );

    await act(async () => {
      const p1 = result.current(action1);
      const p2 = result.current(action2);

      // First dispatch animates
      await vi.advanceTimersByTimeAsync(110);
      await p1;

      // Second dispatch should now be processing
      await vi.advanceTimersByTimeAsync(110);
      await p2;
    });

    // Both should have been called, in order
    expect(callOrder).toEqual([1, 2]);
    expect(mockAdapter.submitAction).toHaveBeenCalledTimes(2);
  });

  it("updates state with events in eventHistory", async () => {
    const { result } = renderHook(() => useGameDispatch());
    const action = { type: "PassPriority" as const };

    await act(async () => {
      const promise = result.current(action);
      await vi.runAllTimersAsync();
      await promise;
    });

    expect(useGameStore.getState().eventHistory).toEqual(mockEvents);
    expect(useGameStore.getState().events).toEqual(mockEvents);
  });

  it("shares in-flight deduplication with outcome dispatch while retaining its void contract", async () => {
    const { result } = renderHook(() => useGameDispatch());
    const action = { type: "PassPriority" as const };
    await act(async () => {
      const first = result.current(action);
      await expect(dispatchActionWithOutcome(action, 0))
        .resolves.toEqual({ status: "superseded", cause: "duplicate" });
      await expect(result.current(action)).resolves.toBeUndefined();
      expect(mockAdapter.submitAction).toHaveBeenCalledTimes(1);
      await vi.runAllTimersAsync();
      await expect(first).resolves.toBeUndefined();
    });
    expect(useGameStore.getState().gameState).toBe(mockState);
  });

  it("does not play immediate scheduled SFX for grouped flurry or displayOnly life effects", async () => {
    vi.mocked(normalizeEventsWithCollected).mockReturnValueOnce({ steps: [
      {
        duration: 100,
        effects: [
          {
            event: {
              type: "GroupedDamageFlurry",
              data: { player_id: 0, source_ids: [1, 2], total_damage: 2, hit_count: 2 },
            },
            duration: 100,
          },
          {
            event: { type: "LifeChanged", data: { player_id: 0, amount: -2 } },
            duration: 100,
            displayOnly: true,
          },
        ],
      },
    ], collected: [] });

    const { result } = renderHook(() => useGameDispatch());

    await act(async () => {
      const promise = result.current({ type: "PassPriority" });
      expect(mockPlaySfxForStep).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(110);
      await promise;
    });

    expect(mockPlaySfxForStep).not.toHaveBeenCalled();
  });
});
