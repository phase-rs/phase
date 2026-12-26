import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, WaitingFor } from "../../../adapter/types";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory";
import { buildGameState, buildPlayers, buildPriorityWaitingFor, buildStackEntry } from "../../../test/factories/gameStateFactory";

const dispatchAction = vi.fn();
const dispatchResolveAll = vi.fn();
let passInFlight = false;

vi.mock("../../dispatch", () => ({
  dispatchAction: (action: unknown) => dispatchAction(action),
  dispatchResolveAll: (...args: unknown[]) => dispatchResolveAll(...args),
  isAutomaticPassInFlight: () => passInFlight,
}));

vi.mock("../../../hooks/usePlayerId", async (importOriginal) => {
  // Spread the real module so pure helpers added later (e.g.
  // resolveDeclareAttackersOwner, consumed by the attacker controls) keep
  // working; only the seat read stays mocked.
  const actual = await importOriginal<typeof import("../../../hooks/usePlayerId")>();
  return {
    ...actual,
    getPlayerId: () => 0,
  };
});

let storeState: {
  waitingFor: WaitingFor | null;
  gameState: GameState | null;
  autoPassRecommended: boolean;
};
let waitingForSubscriber: (() => void) | null = null;
/** Every store subscriber, the stale-state watchdog's included. */
const storeSubscribers = new Set<() => void>();

vi.mock("../../../stores/gameStore", () => ({
  isAuthorityRemote: () => false,
  useGameStore: {
    getState: () => storeState,
    setState: vi.fn(),
    subscribe: (_selector: unknown, callback: () => void) => {
      waitingForSubscriber = callback;
      storeSubscribers.add(callback);
      return () => {
        storeSubscribers.delete(callback);
        if (waitingForSubscriber === callback) waitingForSubscriber = null;
      };
    },
  },
}));

let animationSpeedMultiplier = 1.0;
let fullControl = false;

vi.mock("../../../stores/preferencesStore", () => ({
  usePreferencesStore: {
    subscribe: () => () => {},
    getState: () => ({
      aiSeats: [],
      animationSpeedMultiplier,
      priorityPassingMode: fullControl ? "FullControl" : "Standard",
    }),
  },
  holdsFullControl: (mode: string) => mode === "FullControl",
}));

vi.mock("../aiController", () => ({
  createAIController: () => ({
    start: vi.fn(),
    stop: vi.fn(),
    dispose: vi.fn(),
  }),
}));

import { usePassPress } from "../../passPressState";
import { createGameLoopController } from "../gameLoopController";
import { newCardGestureHoldOwner, useUiStore } from "../../../stores/uiStore";

function priority(player: number): WaitingFor {
  return buildPriorityWaitingFor({ data: { player } });
}

function stateFor(waitingFor: WaitingFor, priorityPlayer: number): GameState {
  return buildGameState({
    waiting_for: waitingFor,
    priority_player: priorityPlayer,
    phase: "PreCombatMain",
    stack: [],
    objects: buildObjectMap(buildGameObject({ id: 1 })),
    players: buildPlayers([0, 1]),
  });
}

describe("gameLoopController auto-pass authorization", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    dispatchAction.mockReset();
    // The real `dispatchAction` returns a promise and the auto-pass beat now
    // attaches a rejection handler to it, so the mock must be promise-shaped.
    dispatchAction.mockResolvedValue(undefined);
    dispatchResolveAll.mockReset();
    waitingForSubscriber = null;
    storeSubscribers.clear();
    animationSpeedMultiplier = 1.0;
    fullControl = false;
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it.each([
    ["holds the window on a saved Full Control", undefined, 0],
    ["passes it while the engine holds Auto-pass over that saved Full Control", "AutoPass", 1],
  ] as const)("%s", async (_label, engineMode, passes) => {
    fullControl = true;
    const waitingFor = priority(0);
    const gameState = stateFor(waitingFor, 0);
    storeState = {
      waitingFor,
      gameState: engineMode ? { ...gameState, priority_passing_modes: { 0: engineMode } } : gameState,
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "local" });
    controller.start();
    await vi.advanceTimersByTimeAsync(200);

    expect(dispatchAction).toHaveBeenCalledTimes(passes);
    controller.dispose();
  });

  it("says that it passes the window by itself until it has given up on it", async () => {
    const automatic = () => usePassPress.getState().automatic;
    const waitingFor = priority(0);
    storeState = { waitingFor, gameState: stateFor(waitingFor, 0), autoPassRecommended: true };
    let answer = () => {};
    dispatchAction.mockImplementation(() => new Promise<void>((resolve) => { answer = resolve; }));
    const controller = createGameLoopController({ mode: "local" });
    controller.start();
    expect(automatic()).toBe(true);
    // The window stays on offer after every one of its tries, each of which takes a while.
    for (let tries = 1; tries <= 3; tries++) {
      await vi.advanceTimersByTimeAsync(5000);
      expect([dispatchAction.mock.calls.length, automatic()]).toEqual([tries, true]);
      answer();
      await vi.advanceTimersByTimeAsync(0);
    }
    expect(automatic()).toBe(false);
    // The next window is a new offer.
    storeState = { ...storeState, waitingFor: priority(0), gameState: { ...storeState.gameState! }, lastCommittedSeq: 2 } as typeof storeState;
    storeSubscribers.forEach((notify) => notify());
    expect(automatic()).toBe(true);
    controller.dispose();
    expect(automatic()).toBe(false);
  });

  it("auto-passes when the local player controls another player's turn", async () => {
    const waitingFor = priority(1);
    storeState = {
      waitingFor,
      gameState: stateFor(waitingFor, 0),
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "local" });
    controller.start();

    await vi.advanceTimersByTimeAsync(200);

    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
    controller.dispose();
  });

  it("does not auto-pass when another player controls the local player's turn", async () => {
    const waitingFor = priority(0);
    storeState = {
      waitingFor,
      gameState: stateFor(waitingFor, 1),
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "local" });
    controller.start();

    await vi.advanceTimersByTimeAsync(200);

    expect(dispatchAction).not.toHaveBeenCalled();
    controller.dispose();
  });

  it("cancels a scheduled local auto-pass when priority moves away from the local player", async () => {
    const humanPriority = priority(0);
    storeState = {
      waitingFor: humanPriority,
      gameState: {
        ...stateFor(humanPriority, 0),
        phase: "PostCombatMain",
      },
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "local" });
    controller.start();

    const aiPriority = priority(1);
    storeState = {
      waitingFor: aiPriority,
      gameState: {
        ...stateFor(aiPriority, 1),
        phase: "End",
      },
      autoPassRecommended: true,
    };
    waitingForSubscriber?.();

    await vi.advanceTimersByTimeAsync(200);

    expect(dispatchAction).not.toHaveBeenCalled();
    controller.dispose();
  });

  it("re-checks the engine auto-pass recommendation before firing a delayed auto-pass", async () => {
    // Phase-stop gating now lives in the engine, surfaced via `autoPassRecommended`
    // (a phase stop on the new phase flips it to false). The controller must
    // re-read the latest recommendation at fire time and cancel the delayed
    // auto-pass when the engine no longer recommends it.
    const waitingFor = priority(0);
    storeState = {
      waitingFor,
      gameState: {
        ...stateFor(waitingFor, 0),
        phase: "Upkeep",
      },
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "local" });
    controller.start();

    storeState = {
      waitingFor,
      gameState: {
        ...stateFor(waitingFor, 0),
        phase: "PreCombatMain",
      },
      // Engine now recommends against auto-pass (phase stop on PreCombatMain).
      autoPassRecommended: false,
    };

    await vi.advanceTimersByTimeAsync(200);

    expect(dispatchAction).not.toHaveBeenCalled();
    controller.dispose();
  });

  it("scales the auto-pass beat by the animation-speed multiplier (2x doubles the wait)", async () => {
    animationSpeedMultiplier = 2.0;
    const waitingFor = priority(1);
    storeState = {
      waitingFor,
      gameState: stateFor(waitingFor, 0),
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "local" });
    controller.start();

    // At the un-scaled 200ms beat the pass must NOT have fired yet — proves the
    // multiplier actually stretched the beat (reach-guard against a vacuous 0-beat).
    await vi.advanceTimersByTimeAsync(200);
    expect(dispatchAction).not.toHaveBeenCalled();

    // The doubled 400ms beat elapses and the pass dispatches.
    await vi.advanceTimersByTimeAsync(200);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
    controller.dispose();
  });

  it("passes immediately (0ms beat) when the animation-speed multiplier is 0 without skipping the dispatch", async () => {
    animationSpeedMultiplier = 0;
    const waitingFor = priority(1);
    storeState = {
      waitingFor,
      gameState: stateFor(waitingFor, 0),
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "local" });
    controller.start();

    // Zero multiplier collapses the beat to 0ms but must still dispatch the pass.
    await vi.advanceTimersByTimeAsync(0);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
    controller.dispose();
  });

  it("attaches a rejection handler to the auto-pass dispatch", async () => {
    // The auto-pass beat is a `dispatchAction` call site with no caller to
    // propagate to. A P2P guest sitting in auto-pass now rejects on the guest
    // adapter's submission timeout as well as on `action_rejected` /
    // `action_failed` / host disconnect, so every beat must swallow its own
    // failure.
    const rejected = Promise.reject(new Error("The host did not answer this action in time"));
    // Keep the probe itself from leaking a rejection regardless of what the
    // controller does; `catch` is spied only afterwards, so this handler is not
    // counted.
    rejected.catch(() => undefined);
    const attachedHandler = vi.spyOn(rejected, "catch");
    dispatchAction.mockReturnValueOnce(rejected);
    const waitingFor = priority(1);
    storeState = {
      waitingFor,
      gameState: stateFor(waitingFor, 0),
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    await vi.advanceTimersByTimeAsync(200);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });

    // The beat must attach its own rejection handler. Asserting on the absence
    // of a `process` "unhandledRejection" event cannot see this: vitest's spy
    // machinery observes the promise it returns, which marks the rejection
    // handled no matter what the caller does.
    expect(attachedHandler).toHaveBeenCalled();
    controller.dispose();
  });

  it("retries a failed automated pass for an unchanged offer, up to a limit, then waits for a new offer", async () => {
    // The engine's offer does not change when a submission is rejected or
    // times out. A single failure must not silently end standing AutoPass for
    // that offer, and a persistent one must not loop: the controller tries a
    // bounded number of times (each failure is reported by `dispatchAction`),
    // then waits for the engine to offer something new.
    dispatchAction.mockRejectedValue(new Error("The host did not answer this action in time"));
    const waitingFor = priority(1);
    storeState = {
      waitingFor,
      gameState: stateFor(waitingFor, 0),
      autoPassRecommended: true,
      lastCommittedSeq: 7,
    } as typeof storeState;

    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    await vi.advanceTimersByTimeAsync(1_000);
    expect(dispatchAction).toHaveBeenCalledTimes(3);

    // A store update that leaves the offer unchanged does not retry again.
    storeSubscribers.forEach((notify) => notify());
    await vi.advanceTimersByTimeAsync(1_000);
    expect(dispatchAction).toHaveBeenCalledTimes(3);

    // A new offer starts a fresh set of attempts.
    storeState = { ...storeState, lastCommittedSeq: 8 } as typeof storeState;
    storeSubscribers.forEach((notify) => notify());
    await vi.advanceTimersByTimeAsync(1_000);
    expect(dispatchAction).toHaveBeenCalledTimes(6);
    controller.dispose();
  });

  it("never starts Resolve All at elevated pressure and honors Full Control", async () => {
    const waitingFor = priority(0);
    fullControl = true;
    storeState = {
      waitingFor,
      gameState: {
        ...stateFor(waitingFor, 0),
        stack: Array.from({ length: 10 }, () => buildStackEntry()),
      },
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "ai" });
    controller.start();

    await vi.advanceTimersByTimeAsync(1_000);

    expect(dispatchResolveAll).not.toHaveBeenCalled();
    expect(dispatchAction).not.toHaveBeenCalled();
    controller.dispose();
  });

  it("uses ordinary recommended auto-pass at elevated pressure when Full Control is off", async () => {
    const waitingFor = priority(0);
    fullControl = false;
    storeState = {
      waitingFor,
      gameState: {
        ...stateFor(waitingFor, 0),
        stack: Array.from({ length: 10 }, () => buildStackEntry()),
      },
      autoPassRecommended: true,
    };

    const controller = createGameLoopController({ mode: "ai" });
    controller.start();

    await vi.advanceTimersByTimeAsync(1_000);

    expect(dispatchResolveAll).not.toHaveBeenCalled();
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
    controller.dispose();
  });

  it("reports a card-held window as manual and resumes auto-pass on release", async () => {
    const waitingFor = priority(0);
    storeState = { waitingFor, gameState: stateFor(waitingFor, 0), autoPassRecommended: true };
    const controller = createGameLoopController({ mode: "local" });
    controller.start();

    // Lifting a card clears the armed beat before it fires.
    const owner = newCardGestureHoldOwner();
    useUiStore.getState().acquireCardGestureHold(owner);
    expect(usePassPress.getState().automatic).toBe(false);
    await vi.advanceTimersByTimeAsync(500);
    expect(dispatchAction).not.toHaveBeenCalled();

    // Releasing it re-runs the check; the pass goes out once.
    useUiStore.getState().releaseCardGestureHold(owner);
    expect(usePassPress.getState().automatic).toBe(true);
    await vi.advanceTimersByTimeAsync(200);
    expect(dispatchAction).toHaveBeenCalledTimes(1);
    controller.dispose();
  });

  it.each([[true, "on its way"], [false, "still queued"]])("a card lifted while the automatic pass is sent (%s) leaves the window to whoever answers it: %s", async (inFlight) => {
    const waitingFor = priority(0);
    storeState = { waitingFor, gameState: stateFor(waitingFor, 0), autoPassRecommended: true };
    let settle = () => {};
    dispatchAction.mockImplementationOnce(() => new Promise<void>((resolve) => { settle = resolve; }));
    const controller = createGameLoopController({ mode: "local" });
    controller.start();
    await vi.advanceTimersByTimeAsync(200);
    expect(dispatchAction).toHaveBeenCalledTimes(1);

    passInFlight = inFlight;
    const owner = newCardGestureHoldOwner();
    useUiStore.getState().acquireCardGestureHold(owner);
    expect(usePassPress.getState().automatic).toBe(inFlight);

    // The answer is there: with the card still lifted the window is the player's.
    passInFlight = false;
    settle();
    await vi.advanceTimersByTimeAsync(0);
    expect(usePassPress.getState().automatic).toBe(false);
    useUiStore.getState().releaseCardGestureHold(owner);
    controller.dispose();
  });

  it("stays held until every owner has released", async () => {
    const waitingFor = priority(0);
    storeState = { waitingFor, gameState: stateFor(waitingFor, 0), autoPassRecommended: true };
    const first = newCardGestureHoldOwner();
    const second = newCardGestureHoldOwner();
    useUiStore.getState().acquireCardGestureHold(first);
    useUiStore.getState().acquireCardGestureHold(second);
    const controller = createGameLoopController({ mode: "local" });
    controller.start();

    useUiStore.getState().releaseCardGestureHold(first);
    await vi.advanceTimersByTimeAsync(500);
    expect(dispatchAction).not.toHaveBeenCalled();

    useUiStore.getState().releaseCardGestureHold(second);
    await vi.advanceTimersByTimeAsync(200);
    expect(dispatchAction).toHaveBeenCalledTimes(1);
    controller.dispose();
  });
});
