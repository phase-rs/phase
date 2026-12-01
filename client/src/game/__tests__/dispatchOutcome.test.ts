import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, SubmitResult } from "../../adapter/types";
import { AdapterError, AdapterErrorCode, nextSnapshotSeq } from "../../adapter/types";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction, dispatchActionWithOutcome, isDispatchIdle } from "../dispatch";

// Scryfall Oracle: Ob Nixilis, the Fallen (154104b7-4125-4276-8bc7-9a6edfe48cb9).
const printedText = "Landfall — Whenever a land you control enters, you may have target player lose 3 life. If you do, put three +1/+1 counters on Ob Nixilis.";
const source = gameObjectFactory.creature(3, 3).legendary().onBattlefield()
  .named("Ob Nixilis, the Fallen").withId(100).build();
const state = gameStateFactory.withPlayers(0, 1).withObjects(source).priority(0).onTurn(3).build();
const choiceState = gameStateFactory.withPlayers(0, 1).withObjects(source).onTurn(3)
  .optionalEffectChoice({ player: 0, source_id: source.id, description: printedText }).build();
const pass: GameAction = { type: "PassPriority" };
const preference: GameAction = { type: "SetPhaseStops", data: { stops: [] } };
const legal = buildLegalActionsResult({ actions: [pass] });

function seed(overrides: Partial<EngineAdapter> = {}) {
  const adapter = buildEngineAdapterMock(state, {
    getSnapshot: vi.fn(async () => ({ state, legalResult: legal, seq: nextSnapshotSeq() })),
    ...overrides,
  });
  useGameStore.setState({
    adapter, gameId: null, gameMode: "ai", gameState: state,
    waitingFor: state.waiting_for, legalActions: legal.actions,
    lastCommittedSeq: 0, pendingUndoId: null, aiSeatIds: [],
    stateHistory: [], turnCheckpoints: [], events: [], eventHistory: [], logHistory: [], nextLogSeq: 0,
  });
  return adapter;
}

let previousAnimationSpeed: number;

beforeEach(() => {
  previousAnimationSpeed = usePreferencesStore.getState().animationSpeedMultiplier;
  abandonPendingDispatches();
  useGameStore.getState().reset();
  useAppNotificationStore.getState().clearNotification();
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
});
afterEach(() => {
  abandonPendingDispatches();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: previousAnimationSpeed });
  vi.restoreAllMocks();
});

describe("dispatchActionWithOutcome committed-pair settlement", () => {
  it("reports applied only after accepting the atomic snapshot", async () => {
    const adapter = seed();
    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "applied" });
    expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith(pass, 0);
    expect(useGameStore.getState().gameState).toBe(state);
    expect(useGameStore.getState().legalActions).toEqual(legal.actions);
    expect(useGameStore.getState().lastCommittedSeq).toBeGreaterThan(0);
    expect(isDispatchIdle()).toBe(true);
  });

  it("reports stale-commit when a submitted action loses the revision gate", async () => {
    const adapter = seed();
    const newer = nextSnapshotSeq();
    useGameStore.getState().commitEngineSnapshot({ state: choiceState,
      legalResult: buildLegalActionsResult({ actions: [] }), seq: newer });
    adapter.getSnapshot.mockResolvedValue({ state, legalResult: legal, seq: newer - 1 });
    await expect(dispatchActionWithOutcome(pass, 0))
      .resolves.toEqual({ status: "superseded", cause: "stale-commit" });
    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(useGameStore.getState().gameState).toBe(choiceState);
    expect(useGameStore.getState().lastCommittedSeq).toBe(newer);
  });

  it.each([AdapterErrorCode.ACTION_REJECTED, AdapterErrorCode.STALE_ACTION])(
    "reports %s as refused without a generic toast", async (code) => {
      const error = new AdapterError(code, "The action is no longer current", true);
      seed({ submitAction: vi.fn().mockRejectedValue(error) });
      await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "refused", error });
      expect(useAppNotificationStore.getState().notification).toBeNull();
      expect(isDispatchIdle()).toBe(true);
    },
  );

  it("reports transport failure as refused, while the void API still rejects", async () => {
    const error = new Error("socket closed");
    seed({ submitAction: vi.fn().mockRejectedValue(error) });
    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "refused", error });
    expect(useAppNotificationStore.getState().notification).toBeNull();
    await expect(dispatchAction(pass, 0)).rejects.toBe(error);
    expect(useAppNotificationStore.getState().notification?.description).toBe(error.message);
  });

  it("settles in-flight and queued duplicates separately from the applied originals", async () => {
    let release!: (value: SubmitResult) => void;
    const gate = new Promise<SubmitResult>((resolve) => { release = resolve; });
    const adapter = seed({ submitAction: vi.fn().mockReturnValueOnce(gate).mockResolvedValue({ events: [] }) });
    const settled: string[] = [];
    const first = dispatchActionWithOutcome(pass, 0).then((outcome) => { settled.push("first"); return outcome; });
    await expect(dispatchActionWithOutcome(pass, 0))
      .resolves.toEqual({ status: "superseded", cause: "duplicate" });
    const queued = dispatchActionWithOutcome(preference, 0).then((outcome) => { settled.push("queued"); return outcome; });
    await expect(dispatchActionWithOutcome(preference, 0))
      .resolves.toEqual({ status: "superseded", cause: "duplicate" });
    expect(settled).toEqual([]);
    release({ events: [] });
    await expect(first).resolves.toEqual({ status: "applied" });
    await expect(queued).resolves.toEqual({ status: "applied" });
    expect(settled).toEqual(["first", "queued"]);
    expect(adapter.submitAction).toHaveBeenCalledTimes(2);
  });

  it("reports queue-dropped when the next prompt no longer admits a queued response", async () => {
    let release!: (value: SubmitResult) => void;
    const gate = new Promise<SubmitResult>((resolve) => { release = resolve; });
    const adapter = seed({ submitAction: vi.fn(() => gate), getSnapshot: vi.fn(async () => ({
      state: choiceState, legalResult: buildLegalActionsResult({ actions: [] }), seq: nextSnapshotSeq(),
    })) });
    const first = dispatchActionWithOutcome(pass, 0);
    const queued = dispatchActionWithOutcome({ type: "SelectCards", data: { cards: [] } }, 0);
    release({ events: [] });
    await expect(first).resolves.toEqual({ status: "applied" });
    await expect(queued).resolves.toEqual({ status: "superseded", cause: "queue-dropped" });
    expect(adapter.submitAction).toHaveBeenCalledTimes(1);
    expect(useGameStore.getState().waitingFor).toEqual(choiceState.waiting_for);
  });

  it("settles an abandoned queue once and prevents its old continuation committing", async () => {
    let release!: (value: SubmitResult) => void;
    const gate = new Promise<SubmitResult>((resolve) => { release = resolve; });
    const adapter = seed({ submitAction: vi.fn(() => gate) });
    const settled: string[] = [];
    const first = dispatchActionWithOutcome(pass, 0).then((outcome) => { settled.push("first"); return outcome; });
    const queued = dispatchActionWithOutcome(preference, 0).then((outcome) => { settled.push("queued"); return outcome; });
    abandonPendingDispatches();
    await expect(queued).resolves.toEqual({ status: "superseded", cause: "abandoned" });
    release({ events: [] });
    await expect(first).resolves.toEqual({ status: "superseded", cause: "abandoned" });
    expect(settled).toEqual(["queued", "first"]);
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
    expect(useGameStore.getState().lastCommittedSeq).toBe(0);
    expect(isDispatchIdle()).toBe(true);
  });

  it.each(["resolve", "reject"] as const)(
    "retains the first invalidating boundary across later abandonment when submissions %s",
    async (completion) => {
      const error = new Error("late submission failure");
      let finishFirst!: () => void;
      let finishSecond!: () => void;
      const firstGate = new Promise<SubmitResult>((resolve, reject) => {
        finishFirst = () => completion === "resolve" ? resolve({ events: [] }) : reject(error);
      });
      const secondGate = new Promise<SubmitResult>((resolve, reject) => {
        finishSecond = () => completion === "resolve" ? resolve({ events: [] }) : reject(error);
      });
      const adapter = seed({
        submitAction: vi.fn().mockReturnValueOnce(firstGate).mockReturnValueOnce(secondGate),
      });
      const settled: string[] = [];
      const first = dispatchActionWithOutcome(pass, 0)
        .then((outcome) => { settled.push("first"); return outcome; });
      const firstQueued = dispatchActionWithOutcome(preference, 0)
        .then((outcome) => { settled.push("first-queued"); return outcome; });
      abandonPendingDispatches({ cause: "undo" });
      await expect(firstQueued).resolves.toEqual({ status: "superseded", cause: "undo" });

      const second = dispatchActionWithOutcome(pass, 0)
        .then((outcome) => { settled.push("second"); return outcome; });
      const secondQueued = dispatchActionWithOutcome(preference, 0)
        .then((outcome) => { settled.push("second-queued"); return outcome; });
      abandonPendingDispatches();
      await expect(secondQueued).resolves.toEqual({ status: "superseded", cause: "abandoned" });
      finishFirst();
      finishSecond();

      await expect(first).resolves.toEqual({ status: "superseded", cause: "undo" });
      await expect(second).resolves.toEqual({ status: "superseded", cause: "abandoned" });
      expect(settled.sort()).toEqual(["first", "first-queued", "second", "second-queued"]);
      expect(adapter.submitAction).toHaveBeenCalledTimes(2);
      expect(adapter.getSnapshot).not.toHaveBeenCalled();
      expect(useGameStore.getState().lastCommittedSeq).toBe(0);
      expect(isDispatchIdle()).toBe(true);
    },
  );

  it("reports a pending undo without submitting, then applies after the undo fence clears", async () => {
    const adapter = seed();
    useGameStore.setState({ pendingUndoId: 3 });
    await expect(dispatchActionWithOutcome(pass, 0))
      .resolves.toEqual({ status: "superseded", cause: "undo" });
    expect(adapter.submitAction).not.toHaveBeenCalled();
    useGameStore.setState({ pendingUndoId: null });
    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "applied" });
  });
});
