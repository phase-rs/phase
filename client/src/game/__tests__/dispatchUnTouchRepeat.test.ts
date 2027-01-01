/**
 * An Un-card touch (Vile Bile) is an event, not an answer to a prompt: each
 * pointer entry is its own instance. The dispatch queue's duplicate guard —
 * same action, same actor, same prompt — must not collapse repeated touches of
 * one object made while an earlier dispatch is still in flight.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  EngineAdapter,
  EngineSnapshot,
  GameAction,
  GameEvent,
  GameState,
  StackEntry,
  SubmitResult,
} from "../../adapter/types";
import { AdapterError, AdapterErrorCode, nextSnapshotSeq } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { trackSeatActivations } from "../../components/board/seatActivation";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
  buildStackEntry,
} from "../../test/factories/gameStateFactory";
import { dispatchAction, dispatchActionForGameSession } from "../dispatch";
import {
  retainTouchTracking,
  UN_TOUCH_ATTRIBUTE,
  UN_TOUCH_INCARNATION_ATTRIBUTE,
} from "../unTouch";

const TOUCH: GameAction = {
  type: "UnAction",
  data: { action: { type: "TouchObject", data: { target: { object_id: 7, incarnation: 0 } } } },
};

function seed(submitAction: EngineAdapter["submitAction"]): EngineAdapter {
  const state = buildGameState({ waiting_for: buildPriorityWaitingFor() });
  state.un_actions = { enabled_players: [0], touchable: [{ object_id: 7, incarnation: 0 }] };
  const legal = buildLegalActionsResult({ actions: [{ type: "PassPriority" }] });
  const adapter: EngineAdapter = {
    initialize: vi.fn().mockResolvedValue(undefined),
    initializeGame: vi.fn().mockResolvedValue({ events: [] } as SubmitResult),
    restoreState: vi.fn(),
    dispose: vi.fn(),
    submitAction,
    getState: vi.fn(async () => useGameStore.getState().gameState ?? state),
    getLegalActions: vi.fn(async () => legal),
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => ({
      state: useGameStore.getState().gameState ?? state,
      legalResult: legal,
      seq: nextSnapshotSeq(),
    })),
  };
  useGameStore.setState({
    gameId: null,
    gameMode: "ai",
    adapter,
    gameState: state,
    waitingFor: state.waiting_for,
    legalActions: legal.actions,
    events: [],
    eventHistory: [],
    logHistory: [],
    nextLogSeq: 0,
    stateHistory: [],
    turnCheckpoints: [],
    lastCommittedSeq: 0,
  });
  return adapter;
}

describe("dispatching Un-card touches", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    vi.useFakeTimers();
  });

  it("submits every touch of the same object made while one is in flight", async () => {
    const adapter = seed(vi.fn(async (): Promise<SubmitResult> => ({ events: [], log_entries: [] })));

    const first = dispatchAction(TOUCH, 0);
    const second = dispatchAction(TOUCH, 0);
    const third = dispatchAction(TOUCH, 0);
    await vi.runAllTimersAsync();
    await Promise.all([first, second, third]);

    expect(adapter.submitAction).toHaveBeenCalledTimes(3);
    expect(vi.mocked(adapter.submitAction).mock.calls.every(([action]) => action === TOUCH)).toBe(true);
  });

  it("still drops a repeated prompt answer as a duplicate", async () => {
    const adapter = seed(vi.fn(async (): Promise<SubmitResult> => ({ events: [], log_entries: [] })));
    const pass: GameAction = { type: "PassPriority" };

    const first = dispatchAction(pass, 0);
    const second = dispatchAction(pass, 0);
    await vi.runAllTimersAsync();
    await Promise.all([first, second]);

    expect(adapter.submitAction).toHaveBeenCalledTimes(1);
  });

  it("drops a queued touch if the target incarnation is no longer current", async () => {
    let callCount = 0;
    const adapter = seed(vi.fn(async (): Promise<SubmitResult> => {
      callCount += 1;
      if (callCount === 1) {
        // First action resolves Cloudshift/blink: bumps object 7's incarnation to 1
        const updatedState = { ...useGameStore.getState().gameState! };
        updatedState.un_actions = { enabled_players: [0], touchable: [{ object_id: 7, incarnation: 1 }] };
        useGameStore.setState({ gameState: updatedState });
      }
      return { events: [], log_entries: [] };
    }));

    const pass: GameAction = { type: "PassPriority" };
    // Pass is in flight; touch targeting old incarnation 0 is queued behind it
    const passPromise = dispatchAction(pass, 0);
    const touchPromise = dispatchAction(TOUCH, 0);
    await vi.runAllTimersAsync();
    await Promise.all([passPromise, touchPromise]);

    // Pass was submitted, but the queued touch for incarnation 0 was dropped because incarnation 1 is current
    expect(adapter.submitAction).toHaveBeenCalledTimes(1);
    expect(vi.mocked(adapter.submitAction).mock.calls[0][0]).toEqual(pass);
  });
});

describe("dispatching loop-recording key edges", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("submits a press, release and press made at one prompt while the first is in flight", async () => {
    const adapter = seed(vi.fn(async (): Promise<SubmitResult> => ({ events: [], log_entries: [] })));
    const held: GameAction = { type: "SetLoopRecordingKey", data: { key: { Held: { scope: "AllTurns" } } } };
    const released: GameAction = { type: "SetLoopRecordingKey", data: { key: "Released" } };
    const { gameSessionGeneration } = useGameStore.getState();

    const sends = [held, released, held].map((action) =>
      dispatchActionForGameSession(action, adapter, gameSessionGeneration));
    await vi.runAllTimersAsync();
    await Promise.all(sends);

    expect(vi.mocked(adapter.submitAction).mock.calls.map(([action]) => action)).toEqual([held, released, held]);
  });
});

const TOUCHED_ID = 7;
const EXISTING_ENTRY = buildStackEntry({ id: 1, source_id: 1 });
const TOUCH_ENTRY = buildStackEntry({ id: 2, source_id: TOUCHED_ID });
const TOUCH_RECEIPT = {
  target: { object_id: TOUCHED_ID, incarnation: 0 },
  from_revision: 10,
};
const disposers: Array<() => void> = [];

function touchState(
  revision: number,
  stack: StackEntry[],
  ownTouch: typeof TOUCH_RECEIPT | null = null,
): GameState {
  return buildGameState({
    stack,
    derived: {
      waiting_for_identity: "priority",
      priority_window_identity: revision,
      state_revision: revision,
      ...(ownTouch ? { own_touch: ownTouch } : {}),
    },
  });
}

function touchAdapter(after: GameState, events: GameEvent[] = []): EngineAdapter {
  const legal = buildLegalActionsResult({ actions: [{ type: "PassPriority" }] });
  return {
    initialize: vi.fn().mockResolvedValue(undefined),
    initializeGame: vi.fn().mockResolvedValue({ events: [] } as SubmitResult),
    restoreState: vi.fn(),
    dispose: vi.fn(),
    submitAction: vi.fn(async (): Promise<SubmitResult> => ({ events, log_entries: [] })),
    getState: vi.fn(async () => after),
    getLegalActions: vi.fn(async () => legal),
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => ({
      state: after,
      legalResult: legal,
      seq: nextSnapshotSeq(),
    })),
  };
}

function installTouchStore(adapter: EngineAdapter, before: GameState): void {
  const legal = buildLegalActionsResult({ actions: [{ type: "PassPriority" }] });
  useGameStore.setState({
    gameId: null,
    gameMode: "ai",
    adapter,
    gameState: before,
    waitingFor: before.waiting_for,
    legalActions: legal.actions,
    events: [],
    eventHistory: [],
    logHistory: [],
    nextLogSeq: 0,
    stateHistory: [],
    turnCheckpoints: [],
    lastCommittedSeq: 0,
    gameSessionGeneration: 1,
    pendingUndoId: null,
    rewindCount: 0,
    viewerInteraction: null,
  });
}

function waitForGameState(target: GameState): Promise<void> {
  if (useGameStore.getState().gameState === target) return Promise.resolve();
  // The client targets ES2020, which does not expose Promise.withResolvers.
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  const unsubscribe = useGameStore.subscribe((state) => {
    if (state.gameState !== target) return;
    unsubscribe();
    resolve();
  });
  return promise;
}

/** Drain the dispatch promise chain through its outcome continuation. */
async function flushOutcome(): Promise<void> {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

function touchSetup() {
  const seat = document.createElement("div");
  seat.dataset.playSurface = "a";
  const content = document.createElement("div");
  const card = document.createElement("div");
  card.dataset.permanentCard = "7";
  card.dataset.objectIncarnation = "0";
  card.setAttribute(UN_TOUCH_ATTRIBUTE, "7");
  card.setAttribute(UN_TOUCH_INCARNATION_ATTRIBUTE, "0");
  const control = document.createElement("button");
  card.appendChild(control);
  content.appendChild(card);
  seat.appendChild(content);
  document.body.appendChild(seat);
  disposers.push(trackSeatActivations(content).dispose);
  return { card, control };
}

describe("seat activation across an Un-card touch", () => {
  let releaseTouch: (() => void) | undefined;

  beforeEach(() => {
    useGameStore.getState().reset();
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    vi.useFakeTimers();
    releaseTouch = retainTouchTracking();
  });

  afterEach(() => {
    for (const pointerId of [40, 41, 42, 43, 44, 45]) {
      window.dispatchEvent(new PointerEvent("pointercancel", { bubbles: true, pointerId }));
    }
    for (const dispose of disposers.splice(0)) dispose();
    releaseTouch?.();
    releaseTouch = undefined;
    document.body.innerHTML = "";
    useGameStore.getState().reset();
    vi.useRealTimers();
  });

  async function cleanTouchCarries(pointerId = 41): Promise<void> {
    const before = touchState(10, [EXISTING_ENTRY]);
    const after = touchState(11, [EXISTING_ENTRY, TOUCH_ENTRY], TOUCH_RECEIPT);
    const adapter = touchAdapter(after);
    installTouchStore(adapter, before);
    const { card, control } = touchSetup();
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });

    expect(control.dispatchEvent(new PointerEvent("pointerdown", {
      bubbles: true, cancelable: true, pointerId, pointerType: "touch",
    }))).toBe(true);
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId, pointerType: "touch" }));
    await waitForGameState(after);

    expect(control.dispatchEvent(new PointerEvent("pointerup", {
      bubbles: true, cancelable: true, pointerId, pointerType: "touch",
    }))).toBe(true);
    expect(control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))).toBe(true);
    expect(clicks).toBe(1);
  }

  it("lifts and clicks when the touch's own receipt matches the press revision", async () => {
    await cleanTouchCarries(41);
  });

  it("refuses the lift and click when the snapshot carries no receipt", async () => {
    const before = touchState(10, [EXISTING_ENTRY]);
    const after = touchState(11, [EXISTING_ENTRY, TOUCH_ENTRY]);
    const adapter = touchAdapter(after);
    installTouchStore(adapter, before);
    const { card, control } = touchSetup();
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });

    expect(control.dispatchEvent(new PointerEvent("pointerdown", {
      bubbles: true, cancelable: true, pointerId: 42, pointerType: "touch",
    }))).toBe(true);
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 42, pointerType: "touch" }));
    await waitForGameState(after);

    expect(control.dispatchEvent(new PointerEvent("pointerup", {
      bubbles: true, cancelable: true, pointerId: 42, pointerType: "touch",
    }))).toBe(false);
    expect(control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))).toBe(false);
    expect(clicks).toBe(0);
  });

  it("refuses the lift and click after a newer remote commit replaces the touch's board", async () => {
    const before = touchState(10, [EXISTING_ENTRY]);
    const afterTouch = touchState(11, [EXISTING_ENTRY, TOUCH_ENTRY], TOUCH_RECEIPT);
    const remote = touchState(12, [EXISTING_ENTRY, TOUCH_ENTRY]);
    const adapter = touchAdapter(afterTouch);
    installTouchStore(adapter, before);
    const { card, control } = touchSetup();
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });

    expect(control.dispatchEvent(new PointerEvent("pointerdown", {
      bubbles: true, cancelable: true, pointerId: 43, pointerType: "touch",
    }))).toBe(true);
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 43, pointerType: "touch" }));
    await waitForGameState(afterTouch);
    expect(useGameStore.getState().gameState?.derived?.own_touch).toEqual(TOUCH_RECEIPT);

    const remoteLegal = buildLegalActionsResult({ actions: [{ type: "PassPriority" }] });
    expect(useGameStore.getState().commitEngineSnapshot({
      state: remote,
      legalResult: remoteLegal,
      seq: nextSnapshotSeq(),
    }, { events: [] })).toBe(true);
    expect(useGameStore.getState().gameState).toBe(remote);

    expect(control.dispatchEvent(new PointerEvent("pointerup", {
      bubbles: true, cancelable: true, pointerId: 43, pointerType: "touch",
    }))).toBe(false);
    expect(control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))).toBe(false);
    expect(clicks).toBe(0);
  });

  it("refuses the lift and click when auto-pass resolved the touch's trigger in the same snapshot", async () => {
    const before = touchState(10, [EXISTING_ENTRY]);
    const after = touchState(11, [EXISTING_ENTRY]);
    const adapter = touchAdapter(after);
    installTouchStore(adapter, before);
    const { card, control } = touchSetup();
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });

    expect(control.dispatchEvent(new PointerEvent("pointerdown", {
      bubbles: true, cancelable: true, pointerId: 44, pointerType: "touch",
    }))).toBe(true);
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 44, pointerType: "touch" }));
    await waitForGameState(after);

    expect(control.dispatchEvent(new PointerEvent("pointerup", {
      bubbles: true, cancelable: true, pointerId: 44, pointerType: "touch",
    }))).toBe(false);
    expect(control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))).toBe(false);
    expect(clicks).toBe(0);
  });

  it.each(["refused", "superseded"] as const)(
    "refuses the lift and click when the matching receipt belongs to another pointer and the touch outcome is %s",
    async (status) => {
      const before = touchState(10, [EXISTING_ENTRY]);
      const afterTouch = touchState(11, [EXISTING_ENTRY, TOUCH_ENTRY], TOUCH_RECEIPT);
      const adapter = touchAdapter(afterTouch);
      installTouchStore(adapter, before);
      const { card, control } = touchSetup();
      let clicks = 0;
      control.addEventListener("click", () => { clicks += 1; });

      expect(control.dispatchEvent(new PointerEvent("pointerdown", {
        bubbles: true, cancelable: true, pointerId: 45, pointerType: "touch",
      }))).toBe(true);
      // An earlier touch by another pointer produced this receipt on the board
      // the press is now showing.
      expect(useGameStore.getState().commitEngineSnapshot({
        state: afterTouch,
        legalResult: buildLegalActionsResult({ actions: [{ type: "PassPriority" }] }),
        seq: nextSnapshotSeq(),
      }, { events: [] })).toBe(true);
      expect(useGameStore.getState().gameState).toBe(afterTouch);

      if (status === "refused") {
        const error = new AdapterError(AdapterErrorCode.ACTION_REJECTED, "The touch was refused", true);
        vi.mocked(adapter.submitAction).mockRejectedValue(error);
      } else {
        useGameStore.setState({ gameMode: "spectate" });
      }

      card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 45, pointerType: "touch" }));
      await flushOutcome();
      if (status === "refused") expect(adapter.submitAction).toHaveBeenCalledTimes(1);
      else expect(adapter.submitAction).not.toHaveBeenCalled();

      expect(control.dispatchEvent(new PointerEvent("pointerup", {
        bubbles: true, cancelable: true, pointerId: 45, pointerType: "touch",
      }))).toBe(false);
      expect(control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))).toBe(false);
      expect(clicks).toBe(0);
    },
  );
});
