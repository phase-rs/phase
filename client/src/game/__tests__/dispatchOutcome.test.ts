import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, SubmitResult } from "../../adapter/types";
import { AdapterError, AdapterErrorCode, nextSnapshotSeq } from "../../adapter/types";
import { director } from "../../animation/director";
import { audioManager } from "../../audio/AudioManager";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory";
import {
  abandonPendingDispatches, dispatchAction, dispatchActionForGameSession, dispatchActionWithOutcome, isDispatchIdle,
} from "../dispatch";
import { clearPromptOverlayState } from "../sessionCleanup";
import { GAME_KEY_PREFIX } from "../../constants/storage";

const idb = vi.hoisted(() => ({ records: new Map<string, unknown>() }));

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn(async (key: string) => idb.records.get(key)),
  set: vi.fn().mockResolvedValue(undefined),
}));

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

function deferred<T>() {
  // The client's ES2020 library predates Promise.withResolvers.
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

async function flushDispatchContinuations() {
  // Drain the submit/snapshot/checkpoint promise chains without releasing any gate.
  for (let i = 0; i < 20; i++) await Promise.resolve();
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

  it("does not report applied for a board recovered after the engine lost its state", async () => {
    const lost = new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", false);
    const trusted = gameStateFactory.withPlayers(0, 1).withObjects(source).priority(0).onTurn(2).build();
    idb.records.set(GAME_KEY_PREFIX + "outcome-recovery", trusted);
    const getSnapshot = vi.fn<EngineAdapter["getSnapshot"]>()
      .mockRejectedValueOnce(lost)
      .mockResolvedValue({ state: trusted, legalResult: legal, seq: nextSnapshotSeq() });
    const adapter = seed({ getSnapshot });
    useGameStore.setState({ gameId: "outcome-recovery", gameMode: "local" });

    const outcome = await dispatchActionWithOutcome(pass, 0);

    // The restored board is shown, but nothing shows it holds the action's
    // effect, and the recovery's fence settled the caller as a recovery.
    expect(outcome).toEqual({ status: "superseded", cause: "recovery" });
    expect(adapter.restoreState).toHaveBeenCalledOnce();
    expect(adapter.submitAction).toHaveBeenCalledOnce();
    await flushDispatchContinuations();
    expect(useGameStore.getState().gameState?.turn_number).toBe(2);
    expect(isDispatchIdle()).toBe(true);
  });

  it("reports a state loss that cannot be recovered as refused with the loss", async () => {
    const lost = new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", false);
    const adapter = seed({ getSnapshot: vi.fn().mockRejectedValue(lost) });
    useGameStore.setState({ gameId: "outcome-no-save", gameMode: "local" });

    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "refused", error: lost });

    expect(adapter.restoreState).not.toHaveBeenCalled();
    expect(adapter.submitAction).toHaveBeenCalledOnce();
    await flushDispatchContinuations();
    expect(isDispatchIdle()).toBe(true);
  });

  it("settles a dispatch refused while the engine restores a save as recovery", async () => {
    const adapter = seed();
    useGameStore.setState({
      engineRecoverySession: useGameStore.getState().gameSessionGeneration,
      engineRecoveryClaim: null,
    });
    await expect(dispatchActionWithOutcome(pass, 0))
      .resolves.toEqual({ status: "superseded", cause: "recovery" });
    expect(adapter.submitAction).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
  });

  it.each(["in-flight", "queued"] as const)("keeps a decided %s duplicate across same-stack undo", async (stage) => {
    const gate = deferred<SubmitResult>();
    const adapter = seed({ submitAction: vi.fn(() => gate.promise) });
    const firstSettled = vi.fn();
    const queuedSettled = vi.fn();
    const duplicateSettled = vi.fn();
    const first = dispatchActionWithOutcome(pass, 0).then((outcome) => {
      firstSettled(outcome);
      return outcome;
    });
    const queued = stage === "queued" ? dispatchActionWithOutcome(preference, 0).then((outcome) => {
      queuedSettled(outcome);
      return outcome;
    }) : null;
    const duplicate = dispatchActionWithOutcome(stage === "queued" ? preference : pass, 0).then((outcome) => {
      duplicateSettled(outcome);
      return outcome;
    });
    // No await between admission and the boundary: the old forwarding reaction
    // has not run, but duplicate is already a terminal decision.
    abandonPendingDispatches({ cause: "undo" });
    await expect(duplicate).resolves.toEqual({ status: "superseded", cause: "duplicate" });
    await expect(first).resolves.toEqual({ status: "superseded", cause: "undo" });
    if (queued) await expect(queued).resolves.toEqual({ status: "superseded", cause: "undo" });
    expect(duplicateSettled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause: "duplicate" });
    expect(firstSettled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause: "undo" });
    expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith(pass, 0);
    gate.resolve({ events: [] });
    await flushDispatchContinuations();
    expect(duplicateSettled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause: "duplicate" });
    expect(firstSettled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause: "undo" });
    if (queued) expect(queuedSettled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause: "undo" });
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
    expect(useGameStore.getState().lastCommittedSeq).toBe(0);
    expect(isDispatchIdle()).toBe(true);
  });

  describe.each(["initial", "dequeued"] as const)("%s completed result", (stage) => {
    describe.each(["undo", "clear"] as const)("%s before promise forwarding", (boundary) => {
      it.each(["applied", "stale-commit", "refused"] as const)("retains %s before its observer reaction runs", async (disposition) => {
        const firstGate = deferred<SubmitResult>();
        const error = new Error("snapshot transport closed");
        const staleSeq = nextSnapshotSeq();
        const newerSnapshot = { state, legalResult: legal, seq: nextSnapshotSeq() };
        const firstSnapshot = { state, legalResult: legal, seq: nextSnapshotSeq() };
        const completedSnapshot = {
          state: choiceState, legalResult: buildLegalActionsResult({ actions: [] }),
          seq: disposition === "stale-commit" ? staleSeq : nextSnapshotSeq(),
        };
        const settled = vi.fn();
        let observationsAtBoundary = -1;
        let boundaryRan = false;
        const scheduleBoundary = () => queueMicrotask(() => {
          observationsAtBoundary = settled.mock.calls.length;
          if (boundary === "undo") abandonPendingDispatches({ cause: "undo" });
          else clearPromptOverlayState();
          boundaryRan = true;
        });
        const submitAction = vi.fn<EngineAdapter["submitAction"]>();
        const getSnapshot = vi.fn<EngineAdapter["getSnapshot"]>();
        if (stage === "dequeued") {
          submitAction.mockReturnValueOnce(firstGate.promise);
          getSnapshot.mockResolvedValueOnce(firstSnapshot);
        }
        submitAction.mockResolvedValue({ events: [] });
        getSnapshot.mockImplementation(() => {
          if (disposition === "refused") {
            // Throw synchronously so the refusal is decided in this stack;
            // the boundary runs before the caller can forward the rejection.
            scheduleBoundary();
            throw error;
          }
          return Promise.resolve(completedSnapshot);
        });
        const adapter = seed({ submitAction, getSnapshot });
        if (disposition === "stale-commit") useGameStore.getState().commitEngineSnapshot(newerSnapshot);
        const commitSnapshot = useGameStore.getInitialState().commitEngineSnapshot;
        const commit = vi.spyOn(useGameStore.getState(), "commitEngineSnapshot").mockImplementation((snapshot, options) => {
          const accepted = commitSnapshot(snapshot, options);
          if (snapshot === completedSnapshot) scheduleBoundary();
          return accepted;
        });
        const first = stage === "dequeued" ? dispatchActionWithOutcome(pass, 0) : null;
        const action = stage === "dequeued" ? preference : pass;
        const result = dispatchActionWithOutcome(action, 0).then((outcome) => {
          settled(outcome);
          return outcome;
        });
        if (first) firstGate.resolve({ events: [] });
        const expected = disposition === "applied" ? { status: "applied" }
          : disposition === "refused" ? { status: "refused", error }
          : { status: "superseded", cause: "stale-commit" };
        await expect(result).resolves.toEqual(expected);
        if (first) await expect(first).resolves.toEqual({ status: "applied" });
        await flushDispatchContinuations();
        expect(boundaryRan).toBe(true);
        // An accepted board is recorded at the commit boundary, so its caller has
        // already been told when the boundary runs; the other two are decided later.
        expect(observationsAtBoundary).toBe(disposition === "applied" ? 1 : 0);
        expect(settled).toHaveBeenCalledExactlyOnceWith(expected);
        if (disposition === "refused") {
          expect(settled.mock.calls[0][0].error).toBe(error);
          expect(commit).toHaveBeenCalledTimes(stage === "dequeued" ? 1 : 0);
        } else {
          expect(commit).toHaveBeenLastCalledWith(completedSnapshot, expect.any(Object));
        }
        expect(adapter.submitAction).toHaveBeenCalledTimes(stage === "dequeued" ? 2 : 1);
        expect(adapter.submitAction).toHaveBeenLastCalledWith(action, 0);
        expect(useGameStore.getState().gameState).toBe(disposition === "applied" ? choiceState : state);
        expect(useGameStore.getState().lastCommittedSeq).toBe(disposition === "applied" ? completedSnapshot.seq
          : stage === "dequeued" ? firstSnapshot.seq : disposition === "stale-commit" ? newerSnapshot.seq : 0);
        expect(useAppNotificationStore.getState().notification).toBeNull();
        expect(isDispatchIdle()).toBe(true);
      });
    });
  });

  describe("a queued response that is legal on the board it was chosen from", () => {
    const second: GameAction = { type: "SelectCards", data: { cards: [] } };

    /** The first action moves the prompt on to `nextOffer`; the second was offered with it from the start. */
    function queueBehindFirst(nextOffer: GameAction[]) {
      let release!: (value: SubmitResult) => void;
      const gate = new Promise<SubmitResult>((resolve) => { release = resolve; });
      const submitAction = vi.fn<EngineAdapter["submitAction"]>().mockReturnValueOnce(gate)
        .mockResolvedValue({ events: [] });
      const adapter = seed({ submitAction, getSnapshot: vi.fn(async () => ({
        state: choiceState, legalResult: buildLegalActionsResult({ actions: nextOffer }), seq: nextSnapshotSeq(),
      })) });
      useGameStore.setState({ legalActions: [pass, second] });
      const first = dispatchActionWithOutcome(pass, 0);
      const queued = dispatchActionWithOutcome(second, 0);
      return { adapter, first, queued, release: () => release({ events: [] }) };
    }

    it("is dropped when the next prompt no longer offers it, without reaching the engine", async () => {
      const { adapter, first, queued, release } = queueBehindFirst([]);
      release();
      await expect(first).resolves.toEqual({ status: "applied" });
      await expect(queued).resolves.toEqual({ status: "superseded", cause: "queue-dropped" });
      expect(adapter.submitAction).toHaveBeenCalledTimes(1);
      expect(useGameStore.getState().waitingFor).toEqual(choiceState.waiting_for);
    });

    it("is submitted when the next prompt still offers it, so the drop is a revalidation and not a refusal", async () => {
      const { adapter, first, queued, release } = queueBehindFirst([second]);
      release();
      await expect(first).resolves.toEqual({ status: "applied" });
      await expect(queued).resolves.toEqual({ status: "applied" });
      expect(adapter.submitAction).toHaveBeenCalledTimes(2);
      expect(adapter.submitAction).toHaveBeenLastCalledWith(second, 0);
    });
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
    await expect(first).resolves.toEqual({ status: "superseded", cause: "abandoned" });
    expect(settled).toEqual(["queued", "first"]);
    release({ events: [] });
    await flushDispatchContinuations();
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

      await expect(first).resolves.toEqual({ status: "superseded", cause: "undo" });
      const second = dispatchActionWithOutcome(pass, 0)
        .then((outcome) => { settled.push("second"); return outcome; });
      const secondQueued = dispatchActionWithOutcome(preference, 0)
        .then((outcome) => { settled.push("second-queued"); return outcome; });
      abandonPendingDispatches();
      await expect(secondQueued).resolves.toEqual({ status: "superseded", cause: "abandoned" });
      await expect(second).resolves.toEqual({ status: "superseded", cause: "abandoned" });
      finishFirst();
      finishSecond();
      await flushDispatchContinuations();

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

  it("keeps a pending-undo admission refusal across an immediate prompt clear", async () => {
    const adapter = seed();
    useGameStore.setState({ pendingUndoId: 3 });
    const settled = vi.fn();
    const result = dispatchActionWithOutcome(pass, 0).then((outcome) => {
      settled(outcome);
      return outcome;
    });
    clearPromptOverlayState();
    await expect(result).resolves.toEqual({ status: "superseded", cause: "undo" });
    await flushDispatchContinuations();
    expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause: "undo" });
    expect(adapter.submitAction).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
  });

  it("keeps a spectator admission disposition across an immediate undo boundary", async () => {
    const adapter = seed();
    useGameStore.setState({ gameMode: "spectate" });
    const settled = vi.fn();
    const result = dispatchActionWithOutcome(pass, 0).then((outcome) => {
      settled(outcome);
      return outcome;
    });
    abandonPendingDispatches({ cause: "undo" });
    await expect(result).resolves.toEqual({ status: "superseded", cause: "abandoned" });
    await flushDispatchContinuations();
    expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause: "abandoned" });
    expect(adapter.submitAction).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
  });

  describe.each(["initial submit", "dequeued submit", "snapshot"] as const)("%s suspended", (stage) => {
    describe.each(["abandoned", "undo"] as const)("%s invalidation", (cause) => {
      it.each(["resolve", "reject"] as const)("settles before the gate can %s, without disturbing replacement work", async (completion) => {
        const firstGate = deferred<SubmitResult>();
        const submitGate = deferred<SubmitResult>();
        const snapshotGate = deferred<EngineSnapshot>();
        const replacementGate = deferred<SubmitResult>();
        const firstSnapshot = { state, legalResult: legal, seq: nextSnapshotSeq() };
        const oldSnapshot = { state, legalResult: legal, seq: nextSnapshotSeq() };
        const replacementSnapshot = {
          state: choiceState, legalResult: buildLegalActionsResult({ actions: [] }), seq: nextSnapshotSeq(),
        };
        const submitAction = vi.fn<EngineAdapter["submitAction"]>();
        const getSnapshot = vi.fn<EngineAdapter["getSnapshot"]>();
        if (stage === "dequeued submit") {
          submitAction.mockReturnValueOnce(firstGate.promise);
          getSnapshot.mockResolvedValueOnce(firstSnapshot);
        }
        submitAction
          .mockReturnValueOnce(stage === "snapshot" ? Promise.resolve({ events: [] }) : submitGate.promise)
          .mockReturnValueOnce(replacementGate.promise);
        if (stage === "snapshot") getSnapshot.mockReturnValueOnce(snapshotGate.promise);
        getSnapshot.mockResolvedValue(replacementSnapshot);
        const adapter = seed({ submitAction, getSnapshot });
        const commit = vi.spyOn(useGameStore.getState(), "commitEngineSnapshot");
        const first = stage === "dequeued submit" ? dispatchActionWithOutcome(pass, 0) : null;
        const activeAction = stage === "dequeued submit" ? preference : pass;
        const settled = vi.fn();
        const outcome = dispatchActionWithOutcome(activeAction, 0).then((result) => {
          settled(result);
          return result;
        });
        if (first) {
          expect(adapter.submitAction).toHaveBeenCalledTimes(1);
          firstGate.resolve({ events: [] });
          await expect(first).resolves.toEqual({ status: "applied" });
        }
        await flushDispatchContinuations();
        const submissionCount = stage === "dequeued submit" ? 2 : 1;
        expect(adapter.submitAction).toHaveBeenCalledTimes(submissionCount);
        expect(adapter.submitAction).toHaveBeenLastCalledWith(activeAction, 0);
        expect(adapter.getSnapshot).toHaveBeenCalledTimes(stage === "initial submit" ? 0 : 1);
        expect(settled).not.toHaveBeenCalled();
        expect(isDispatchIdle()).toBe(false);
        commit.mockClear();
        const boardBeforeInvalidation = useGameStore.getState().gameState;
        const seqBeforeInvalidation = useGameStore.getState().lastCommittedSeq;
        const gateSettled = vi.fn();
        if (stage === "snapshot") void snapshotGate.promise.then(gateSettled, gateSettled);
        else void submitGate.promise.then(gateSettled, gateSettled);

        if (cause === "abandoned") clearPromptOverlayState();
        else abandonPendingDispatches({ cause: "undo" });
        await expect(outcome).resolves.toEqual({ status: "superseded", cause });
        expect(gateSettled).not.toHaveBeenCalled();
        expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause });
        expect(commit).not.toHaveBeenCalled();
        expect(isDispatchIdle()).toBe(true);
        // A later, different boundary must not rewrite the first cause.
        abandonPendingDispatches({ cause: cause === "undo" ? "abandoned" : "undo" });

        const replacementSettled = vi.fn();
        const replacement = dispatchActionWithOutcome(activeAction, 0).then((result) => {
          replacementSettled(result);
          return result;
        });
        expect(adapter.submitAction).toHaveBeenCalledTimes(submissionCount + 1);
        const lateError = new Error("late abandoned operation");
        if (stage === "snapshot") {
          if (completion === "resolve") snapshotGate.resolve(oldSnapshot);
          else snapshotGate.reject(lateError);
        } else if (completion === "resolve") submitGate.resolve({ events: [] });
        else submitGate.reject(lateError);
        await flushDispatchContinuations();
        expect(gateSettled).toHaveBeenCalledOnce();
        expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause });
        expect(replacementSettled).not.toHaveBeenCalled();
        expect(commit).not.toHaveBeenCalled();
        expect(useGameStore.getState().gameState).toBe(boardBeforeInvalidation);
        expect(useGameStore.getState().lastCommittedSeq).toBe(seqBeforeInvalidation);
        expect(isDispatchIdle()).toBe(false);
        await expect(dispatchActionWithOutcome(activeAction, 0))
          .resolves.toEqual({ status: "superseded", cause: "duplicate" });
        expect(adapter.submitAction).toHaveBeenCalledTimes(submissionCount + 1);

        replacementGate.resolve({ events: [] });
        await expect(replacement).resolves.toEqual({ status: "applied" });
        await flushDispatchContinuations();
        expect(commit).toHaveBeenCalledExactlyOnceWith(replacementSnapshot, expect.any(Object));
        expect(adapter.getSnapshot).toHaveBeenCalledTimes(stage === "initial submit" ? 1 : 2);
        expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause });
        expect(replacementSettled).toHaveBeenCalledExactlyOnceWith({ status: "applied" });
        expect(useGameStore.getState().gameState).toBe(choiceState);
        expect(useGameStore.getState().waitingFor).toEqual(choiceState.waiting_for);
        expect(useGameStore.getState().legalActions).toEqual(replacementSnapshot.legalResult.actions);
        expect(useGameStore.getState().lastCommittedSeq).toBe(replacementSnapshot.seq);
        expect(useAppNotificationStore.getState().notification).toBeNull();
        expect(isDispatchIdle()).toBe(true);
      });
    });
  });

  it.each(["resolve", "reject"] as const)("does not settle an abandoned void dispatch before its submit gate can %s", async (completion) => {
    const gate = deferred<SubmitResult>();
    const adapter = seed({ submitAction: vi.fn(() => gate.promise) });
    const settled = vi.fn();
    const legacy = dispatchAction(pass, 0).then(settled);
    clearPromptOverlayState();
    await flushDispatchContinuations();
    expect(settled).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
    if (completion === "resolve") gate.resolve({ events: [] });
    else gate.reject(new Error("late void submit"));
    await legacy;
    expect(settled).toHaveBeenCalledExactlyOnceWith(undefined);
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
    expect(useAppNotificationStore.getState().notification).toBeNull();
  });
});

describe("dispatchActionForGameSession, the standing-preference sender", () => {
  it("resolves true when the store accepted the preference's pair", async () => {
    const adapter = seed();
    const generation = useGameStore.getState().gameSessionGeneration;
    await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
      .resolves.toBe(true);
  });

  it("resolves true when the revision gate dropped the pair: the engine took the preference, and nothing would notify a resend", async () => {
    const adapter = seed();
    const newer = nextSnapshotSeq();
    useGameStore.getState().commitEngineSnapshot({ state: choiceState,
      legalResult: buildLegalActionsResult({ actions: [] }), seq: newer });
    adapter.getSnapshot.mockResolvedValue({ state, legalResult: legal, seq: newer - 1 });
    const generation = useGameStore.getState().gameSessionGeneration;
    await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
      .resolves.toBe(true);
    expect(adapter.submitAction).toHaveBeenCalledOnce();
  });

  it("resolves true when the engine took the preference but its state frame was withheld", async () => {
    const adapter = seed({ submitAction: vi.fn().mockResolvedValue({ events: [], log_entries: [], delivery: "withheld" }) });
    const generation = useGameStore.getState().gameSessionGeneration;
    await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
      .resolves.toBe(true);
  });

  it("resolves false for a session that has already ended, without submitting", async () => {
    const adapter = seed();
    const generation = useGameStore.getState().gameSessionGeneration;
    useGameStore.setState({ gameSessionGeneration: generation + 1 });
    await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
      .resolves.toBe(false);
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });
});

describe("the outcome is recorded at the store's commit boundary", () => {
  /** A subscriber that ends the session the moment it sees the new board, inside the notification. */
  function clearOnNewBoard() {
    const unsubscribe = useGameStore.subscribe((current) => {
      if (current.lastCommittedSeq === 0) return;
      unsubscribe();
      abandonPendingDispatches();
    });
  }

  it("still reports applied when a subscriber clears the generation synchronously on the new board", async () => {
    seed();
    clearOnNewBoard();
    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "applied" });
    expect(useGameStore.getState().lastCommittedSeq).toBeGreaterThan(0);
  });

  it("tells the preference sender true under the same subscriber", async () => {
    const adapter = seed();
    clearOnNewBoard();
    const generation = useGameStore.getState().gameSessionGeneration;
    await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
      .resolves.toBe(true);
  });

  it("lets a boundary before acceptance win", async () => {
    let release!: (snapshot: EngineSnapshot) => void;
    seed({ getSnapshot: vi.fn(() => new Promise<EngineSnapshot>((resolve) => { release = resolve; })) });
    const outcome = dispatchActionWithOutcome(pass, 0);
    await flushDispatchContinuations();
    abandonPendingDispatches();
    release({ state, legalResult: legal, seq: nextSnapshotSeq() });
    await expect(outcome).resolves.toEqual({ status: "superseded", cause: "abandoned" });
    expect(useGameStore.getState().lastCommittedSeq).toBe(0);
  });
});

describe("a command the engine acknowledged as a no-op", () => {
  const noOp = () => seed({ submitAction: vi.fn().mockResolvedValue({ events: [], log_entries: [], delivery: "no-op" }) });

  it("is superseded, not applied: the board it reads is the previous one", async () => {
    noOp();
    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "superseded", cause: "no-op" });
  });

  it("keeps the revision gate's drop from turning it into a stale commit", async () => {
    const adapter = noOp();
    const newer = nextSnapshotSeq();
    useGameStore.getState().commitEngineSnapshot({ state: choiceState,
      legalResult: buildLegalActionsResult({ actions: [] }), seq: newer });
    adapter.getSnapshot.mockResolvedValue({ state, legalResult: legal, seq: newer - 1 });
    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "superseded", cause: "no-op" });
  });

  it("still resolves the void dispatch and the preference sender as before", async () => {
    const adapter = noOp();
    await expect(dispatchAction(pass, 0)).resolves.toBeUndefined();
    const generation = useGameStore.getState().gameSessionGeneration;
    await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
      .resolves.toBe(true);
  });
});

describe("an action a browser host answered after its AI follow-up already moved the board on", () => {
  const advanced = () => seed({ submitAction: vi.fn().mockResolvedValue({ events: [], log_entries: [], delivery: "advanced" }) });

  it("is superseded by the follow-up, not applied: the board it reads and the store accepts is the AI's", async () => {
    const cast = { type: "SpellCast", data: { card_id: 100, controller: 0, object_id: 100 } } as const;
    const adapter = seed({ submitAction: vi.fn().mockResolvedValue({ events: [cast], delivery: "advanced" }) });
    // The host's post-submit read is a different board from the one on screen.
    adapter.getSnapshot.mockResolvedValue({ state: choiceState, legalResult: buildLegalActionsResult({ actions: [] }), seq: nextSnapshotSeq() });
    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "superseded", cause: "later-board" });
    expect(adapter.getSnapshot).toHaveBeenCalled();
    expect(useGameStore.getState().gameState).toEqual(choiceState);
    expect(useGameStore.getState().eventHistory).toContain(cast);
    expect(useGameStore.getState().presentedEvents).toBeNull();
    expect(useGameStore.getState().gameState).not.toEqual(state);
  });

  it("still resolves the void dispatch and the preference sender as before", async () => {
    const adapter = advanced();
    await expect(dispatchAction(pass, 0)).resolves.toBeUndefined();
    const generation = useGameStore.getState().gameSessionGeneration;
    await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
      .resolves.toBe(true);
  });
});

describe("the legacy terminal audio follows the commit attempt, not its disposition", () => {
  const gameOver = { type: "GameOver", data: { winner: 0 } } as const;

  it("plays the stinger once for an older pair the revision gate rejected, and resolves the void dispatch", async () => {
    const stinger = vi.spyOn(audioManager, "playStinger").mockImplementation(() => {});
    const adapter = seed({ submitAction: vi.fn().mockResolvedValue({ events: [gameOver], log_entries: [] }) });
    const newer = nextSnapshotSeq();
    useGameStore.getState().commitEngineSnapshot({ state: choiceState,
      legalResult: buildLegalActionsResult({ actions: [] }), seq: newer });
    adapter.getSnapshot.mockResolvedValue({ state, legalResult: legal, seq: newer - 1 });

    await expect(dispatchAction(pass, 0)).resolves.toBeUndefined();

    expect(useGameStore.getState().lastCommittedSeq).toBe(newer);
    expect(useGameStore.getState().gameState).toBe(choiceState);
    expect(stinger).toHaveBeenCalledOnce();
  });

  it("plays it once for the same dispatch when the pair is accepted", async () => {
    const stinger = vi.spyOn(audioManager, "playStinger").mockImplementation(() => {});
    seed({ submitAction: vi.fn().mockResolvedValue({ events: [gameOver], log_entries: [] }) });
    await expect(dispatchAction(pass, 0)).resolves.toBeUndefined();
    expect(stinger).toHaveBeenCalledOnce();
  });
});

describe("a command whose state frame was withheld", () => {
  it("is superseded, not applied: the board shows nothing of it", async () => {
    seed({ submitAction: vi.fn().mockResolvedValue({ events: [], log_entries: [], delivery: "withheld" }) });
    await expect(dispatchActionWithOutcome(pass, 0))
      .resolves.toEqual({ status: "superseded", cause: "state-withheld" });
  });

  it("still resolves the void dispatch the way it always did", async () => {
    seed({ submitAction: vi.fn().mockResolvedValue({ events: [], log_entries: [], delivery: "withheld" }) });
    await expect(dispatchAction(pass, 0)).resolves.toBeUndefined();
    expect(useAppNotificationStore.getState().notification).toBeNull();
  });
});

describe("the void dispatch API keeps its contract", () => {
  it("resolves for a stale refusal and for a supersession, and rejects only for a failure", async () => {
    const stale = new AdapterError(AdapterErrorCode.STALE_ACTION, "The action is no longer current", true);
    seed({ submitAction: vi.fn().mockRejectedValueOnce(stale) });
    await expect(dispatchAction(pass, 0)).resolves.toBeUndefined();
    expect(useAppNotificationStore.getState().notification).toBeNull();
    useGameStore.setState({ gameMode: "spectate" });
    await expect(dispatchAction(pass, 0)).resolves.toBeUndefined();
  });
});

describe("a dialog prompt's answer while it animates", () => {
  const answer: GameAction = { type: "DecideOptionalEffect", data: { accept: true } };
  const lifeLoss: SubmitResult = { events: [{ type: "LifeChanged", data: { player_id: 1, amount: -3 } }] };
  afterEach(() => useUiStore.setState({ answeredPrompt: null }));

  function hold() {
    const play = deferred<void>();
    vi.spyOn(director, "play").mockImplementation(() => play.promise);
    return play;
  }

  function seedChoice(snapshotSeq: () => number) {
    seed({
      submitAction: vi.fn().mockResolvedValue(lifeLoss),
      getSnapshot: vi.fn(async () => ({ state, legalResult: legal, seq: snapshotSeq() })),
    });
    useGameStore.setState({ gameState: choiceState, waitingFor: choiceState.waiting_for });
  }

  it("marks the prompt answered before the next board is committed", async () => {
    seedChoice(nextSnapshotSeq);
    const play = hold();

    const pending = dispatchAction(answer, 0);
    await flushDispatchContinuations();
    expect(useUiStore.getState().answeredPrompt).toBe(choiceState.waiting_for);
    expect(useGameStore.getState().waitingFor).toBe(choiceState.waiting_for);

    play.resolve();
    await pending;
    expect(useGameStore.getState().waitingFor).toEqual(state.waiting_for);
  });

  it("gives the prompt back when no newer board arrives", async () => {
    seedChoice(() => 0);
    useGameStore.setState({ lastCommittedSeq: 1 });
    const play = hold();

    const pending = dispatchAction(answer, 0);
    await flushDispatchContinuations();
    expect(useUiStore.getState().answeredPrompt).toBe(choiceState.waiting_for);
    play.resolve();
    await pending;

    expect(useGameStore.getState().waitingFor).toBe(choiceState.waiting_for);
    expect(useUiStore.getState().answeredPrompt).toBeNull();
  });

  it("keeps the dialog up while this player is still being asked", async () => {
    const again = { ...choiceState, waiting_for: { ...choiceState.waiting_for } };
    seed({
      submitAction: vi.fn().mockResolvedValue(lifeLoss),
      getSnapshot: vi.fn(async () => ({ state: again, legalResult: legal, seq: nextSnapshotSeq() })),
    });
    useGameStore.setState({ gameState: choiceState, waitingFor: choiceState.waiting_for });
    const play = hold();

    const pending = dispatchAction(answer, 0);
    await flushDispatchContinuations();
    expect(useUiStore.getState().answeredPrompt).toBeNull();

    play.resolve();
    await pending;
  });

  it.each([
    ["another seat is asked next", { ...choiceState.waiting_for, data: { ...choiceState.waiting_for.data, player: 1 } }, lifeLoss],
    ["the reply is an old one", state.waiting_for, { ...lifeLoss, stale: true }],
  ])("keeps the dialog when %s", async (_case, next, reply) => {
    seed({
      submitAction: vi.fn().mockResolvedValue(reply),
      getSnapshot: vi.fn(async () => ({
        state: { ...state, waiting_for: next as typeof state.waiting_for }, legalResult: legal, seq: nextSnapshotSeq(),
      })),
    });
    useGameStore.setState({ gameState: choiceState, waitingFor: choiceState.waiting_for });
    const play = hold();

    const pending = dispatchAction(answer, 0);
    await flushDispatchContinuations();
    expect(useUiStore.getState().answeredPrompt).toBeNull();

    play.resolve();
    await pending;
  });

  it("marks it when the answer ends the game", async () => {
    seed({
      submitAction: vi.fn().mockResolvedValue(lifeLoss),
      getSnapshot: vi.fn(async () => ({
        state: { ...state, waiting_for: { type: "GameOver" as const, data: { winner: 0 } } },
        legalResult: legal, seq: nextSnapshotSeq(),
      })),
    });
    useGameStore.setState({ gameState: choiceState, waitingFor: choiceState.waiting_for });
    const play = hold();

    const pending = dispatchAction(answer, 0);
    await flushDispatchContinuations();
    expect(useUiStore.getState().answeredPrompt).toBe(choiceState.waiting_for);

    play.resolve();
    await pending;
  });

  it("leaves a newer mark when an overtaken answer settles", async () => {
    seedChoice(nextSnapshotSeq);
    const play = hold();
    const pending = dispatchAction(answer, 0);
    await flushDispatchContinuations();

    // An undo restores the prompt, and it is answered again before the first settles.
    abandonPendingDispatches({ cause: "undo" });
    const restored = { ...choiceState.waiting_for };
    useGameStore.setState({ waitingFor: restored });
    useUiStore.getState().setAnsweredPrompt(restored);
    play.resolve();
    await pending;

    expect(useUiStore.getState().answeredPrompt).toBe(restored);
  });

  it.each(["TargetSelection", "DeclareAttackers"])("marks nothing for a %s prompt, which is no dialog", async (type) => {
    seedChoice(nextSnapshotSeq);
    useGameStore.setState({ waitingFor: { type, data: { player: 0 } } as unknown as typeof choiceState.waiting_for });
    const play = hold();

    const pending = dispatchAction(answer, 0);
    await flushDispatchContinuations();
    expect(director.play).toHaveBeenCalled();
    expect(useUiStore.getState().answeredPrompt).toBeNull();

    play.resolve();
    await pending;
  });
});
