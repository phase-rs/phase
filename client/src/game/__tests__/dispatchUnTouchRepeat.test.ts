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
import { nextSnapshotSeq } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { trackSeatActivations } from "../../components/board/seatActivation";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
  buildStackEntry,
} from "../../test/factories/gameStateFactory";
import { dispatchAction } from "../dispatch";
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

const TOUCHED_ID = 7;
const EXISTING_ENTRY = buildStackEntry({ id: 1, source_id: 1 });
const TOUCH_ENTRY = buildStackEntry({ id: 2, source_id: TOUCHED_ID });
const OPPONENT_SPELL = buildStackEntry({ id: 3, source_id: 3, controller: 1 });
const OBJECT_TOUCHED: GameEvent = { type: "ObjectTouched", data: { player: 0, object_id: TOUCHED_ID } };
const PRIORITY_PASSED: GameEvent = { type: "PriorityPassed", data: { player_id: 0 } };
const STACK_RESOLVED: GameEvent = { type: "StackResolved", data: { object_id: 1 } };
const disposers: Array<() => void> = [];

function touchState(window: number, stack: StackEntry[]): GameState {
  return buildGameState({
    stack,
    derived: { waiting_for_identity: "priority", priority_window_identity: window },
  });
}

function touchAdapter(after: GameState, events: GameEvent[] = [OBJECT_TOUCHED]): EngineAdapter {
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
    for (const pointerId of [41, 42, 43, 44]) {
      window.dispatchEvent(new PointerEvent("pointercancel", { bubbles: true, pointerId }));
    }
    for (const dispose of disposers.splice(0)) dispose();
    releaseTouch?.();
    releaseTouch = undefined;
    document.body.innerHTML = "";
    useGameStore.getState().reset();
    vi.useRealTimers();
  });

  it("lifts and clicks when the touch opens the next window with its trigger", async () => {
    const before = touchState(0, [EXISTING_ENTRY]);
    const after = touchState(1, [EXISTING_ENTRY, TOUCH_ENTRY]);
    const adapter = touchAdapter(after);
    installTouchStore(adapter, before);
    const { card, control } = touchSetup();
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });

    expect(control.dispatchEvent(new PointerEvent("pointerdown", {
      bubbles: true, cancelable: true, pointerId: 41, pointerType: "touch",
    }))).toBe(true);
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 41, pointerType: "touch" }));
    await waitForGameState(after);

    expect(control.dispatchEvent(new PointerEvent("pointerup", {
      bubbles: true, cancelable: true, pointerId: 41, pointerType: "touch",
    }))).toBe(true);
    expect(control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))).toBe(true);
    expect(clicks).toBe(1);
  });

  it.each([
    ["below the touch's trigger", [EXISTING_ENTRY, OPPONENT_SPELL, TOUCH_ENTRY]],
    ["above the touch's trigger", [EXISTING_ENTRY, TOUCH_ENTRY, OPPONENT_SPELL]],
  ])("refuses the lift and click when the snapshot also carries an opponent's action %s", async (_order, stack) => {
    const before = touchState(0, [EXISTING_ENTRY]);
    const after = touchState(2, stack);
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
    const before = touchState(0, [EXISTING_ENTRY]);
    const afterTouch = touchState(1, [EXISTING_ENTRY, TOUCH_ENTRY]);
    const remote = touchState(2, [EXISTING_ENTRY, TOUCH_ENTRY, OPPONENT_SPELL]);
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

  it("refuses the lift and click when auto-pass passes and resolves the touch's trigger in the same snapshot", async () => {
    const before = touchState(0, [EXISTING_ENTRY]);
    const after = touchState(1, [EXISTING_ENTRY]);
    const adapter = touchAdapter(after, [OBJECT_TOUCHED, PRIORITY_PASSED, STACK_RESOLVED]);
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
});
