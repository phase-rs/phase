// A pile loses a card on screen before its snapshot commits. When that snapshot
// is then refused, the board still holds the card, so the pile's count must say so.
// Dispatch, normalizer, Director, stores and slide are real.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineSnapshot, GameAction, GameEvent, ObjectId, Zone } from "../../adapter/types.ts";
import { nextSnapshotSeq } from "../../adapter/types.ts";
import { presentEffect } from "../../animation/choreography/index.ts";
import { director } from "../../animation/director.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { heldPictureFor, usePileLossStore } from "../../stores/pileLossStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { choreographyContext, pileOnBoard, recordAnimations } from "../../test/helpers/pileOnBoard.ts";
import { abandonPendingDispatches, dispatchActionWithOutcome, processRemoteUpdate } from "../dispatch.ts";

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
}));

const BEARS: ObjectId[] = [100, 101, 102, 103, 104];
const bear = (id: ObjectId, zone: Zone = "Battlefield") => gameObjectFactory.withId(id).named("Runeclaw Bear").creature(2, 2)
  .params({ zone, display_visible_to_viewer: true, color: ["Green"], owner: 1, controller: 1 }).build();
const PASS: GameAction = { type: "PassPriority" };
/** One step, which ends while the card it shows is still leaving. */
// Each run hands over its own copy: a batch already animated once is not animated again.
const LOSS: GameEvent[] = [{ type: "CreatureDestroyed", data: { object_id: 100, source_id: 50 } }];
const { commitEngineSnapshot } = useGameStore.getState();
const board = (lost?: ObjectId) => gameStateFactory.withPlayers(0, 1)
  .withObjects(...BEARS.map((id) => bear(id, id === lost ? "Graveyard" : "Battlefield"))).priority(0).onTurn(3).build();

let snapshot: EngineSnapshot;
let detach: () => void;
const offTheCount = () => [...usePileLossStore.getState().departedIds];
const sliding = () => document.querySelectorAll("[data-pile-slide]").length;

async function until(holds: () => boolean) {
  for (let waited = 0; waited < 10_000 && !holds(); waited += 10) await vi.advanceTimersByTimeAsync(10);
  expect(holds()).toBe(true);
}

beforeEach(() => {
  vi.useFakeTimers();
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
  recordAnimations();
  abandonPendingDispatches();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  useAnimationStore.getState().clearQueue();
  useAnimationStore.setState({ presentationSnapshotSeq: 0, abandonedSnapshotSeq: 0 });

  const state = board();
  const legalResult = buildLegalActionsResult({ actions: [PASS] });
  snapshot = { state: board(100), legalResult, seq: nextSnapshotSeq() };
  useGameStore.setState({
    adapter: buildEngineAdapterMock(state, {
      submitAction: vi.fn(async () => ({ events: [...LOSS] })),
      getSnapshot: vi.fn(async () => snapshot),
    }),
    gameId: null, gameMode: "ai", gameState: state, waitingFor: state.waiting_for, legalActions: legalResult.actions,
    lastCommittedSeq: 0, pendingUndoId: null, aiSeatIds: [],
  });
  pileOnBoard(BEARS);

  // What the overlay does with each step it is given.
  const { context } = choreographyContext();
  const detachPresenter = director.attachPresenter();
  const unsubscribe = useAnimationStore.subscribe(({ activeStep }, previous) => {
    if (!activeStep || activeStep === previous.activeStep) return;
    queueMicrotask(() => {
      const step = { ...context, stepEffects: activeStep.effects, owningStepMs: activeStep.duration, snapshotSeq: snapshot.seq };
      for (const effect of activeStep.effects) presentEffect(effect, step);
      director.presented(activeStep);
    });
  });
  detach = () => {
    unsubscribe();
    detachPresenter();
  };
});

afterEach(() => {
  detach();
  abandonPendingDispatches();
  cancelPresentationTails();
  useGameStore.setState((state) => ({ commitEngineSnapshot, gameSessionGeneration: state.gameSessionGeneration + 1 }));
  useGameStore.getState().reset();
  document.body.replaceChildren();
  vi.useRealTimers();
});

describe.each([
  ["an action of this client", () => dispatchActionWithOutcome(PASS, 0)],
  ["an update from elsewhere", () => processRemoteUpdate(snapshot, [...LOSS])],
])("a pile's loss in %s whose snapshot is refused", (_route, run) => {
  it.each([["still sliding out", false], ["already gone, its cue skipped", true]])("gives the count back with the card %s", async (_name, skip) => {
    let slidingAtCommit = -1;
    let countAtCommit: ObjectId[] = [];
    useGameStore.setState({
      commitEngineSnapshot: () => {
        slidingAtCommit = sliding();
        countAtCommit = offTheCount();
        return false;
      },
    });
    const settled = vi.fn();
    void Promise.resolve(run()).then(settled);
    await until(() => offTheCount().length > 0);
    expect(slidingAtCommit).toBe(-1);
    if (skip) cancelPresentationTails();
    await until(() => settled.mock.calls.length > 0);

    // Lowered until the refusal, by a skipped cue as well.
    expect(countAtCommit).toEqual([100]);
    expect(slidingAtCommit).toBe(skip ? 0 : 1);
    expect(offTheCount()).toEqual([]);
    expect(heldPictureFor(101)).toBeUndefined();
    expect(sliding()).toBe(0);
    await vi.advanceTimersByTimeAsync(20_000);
    expect(offTheCount()).toEqual([]);
  });
});
