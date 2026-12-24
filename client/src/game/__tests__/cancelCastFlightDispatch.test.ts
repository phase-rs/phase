import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameEvent, LocalMutationResult } from "../../adapter/types";
import { director } from "../../animation/director";
import type { AnimationStep } from "../../animation/types";
import { useAnimationStore } from "../../stores/animationStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory";
import {
  buildGameState, buildLegalActionsResult, buildManaPaymentWaitingFor, buildPendingCast, buildStackEntry,
} from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchActionWithOutcome, isDispatchIdle } from "../dispatch";

vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

const BOLT = 31;

/** Lightning Bolt — “Lightning Bolt deals 3 damage to any target.” */
const bolt = (zone: "Hand" | "Stack") => buildGameObject({
  id: BOLT,
  card_id: BOLT,
  name: "Lightning Bolt",
  zone,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
});

/** CR 733.1: an undone cast returns its card to its origin zone. */
const CANCELLED: GameEvent = {
  type: "SpellCastCancelled",
  data: { player_id: 0, object_id: BOLT, returned_to: "Hand" },
};

/** Lightning Bolt cast again straight away in the priority window after the cancel. */
const RECAST: GameAction = {
  type: "CastSpell",
  data: { object_id: BOLT, card_id: BOLT, targets: [] },
};

/** A quick click on another action in the post-cancel priority window. */
const PASS_PRIORITY: GameAction = { type: "PassPriority" };

/** A target choice for the cast the cancel takes away; it is stale once the cancel applies. */
const STALE_TARGET_CHOICE: GameAction = {
  type: "ChooseTarget",
  data: { target: { Player: 1 } },
};

function states() {
  const initial = buildGameState({
    objects: buildObjectMap(bolt("Hand")),
    stack: [buildStackEntry({ id: BOLT, source_id: BOLT })],
    waiting_for: buildManaPaymentWaitingFor(),
    has_pending_cast: true,
    pending_cast: buildPendingCast({ object_id: BOLT }),
  });
  const advanced = buildGameState({
    objects: buildObjectMap(bolt("Hand")),
    turn_number: 2,
  });
  return { initial, advanced };
}

afterEach(() => {
  abandonPendingDispatches();
  vi.useRealTimers();
  vi.restoreAllMocks();
  useGameStore.getState().reset();
  useAnimationStore.getState().clearQueue();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

/** An owned local game whose next mutation applies with `CANCELLED` and publishes its board. */
async function ownedGameThatCancels(
  gameId: string,
  {
    initialLegalActions = [],
    postCancelLegalActions = [RECAST],
  }: {
    /** Legal actions on the resumed board, before the cancel applies. */
    initialLegalActions?: GameAction[];
    /** Legal actions on the post-cancel board read with the cancel's receipt. */
    postCancelLegalActions?: GameAction[];
  } = {},
) {
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  useGameStore.getState().reset();
  const { initial, advanced } = states();
  const before = mockLocalPosition(initial);
  const after = mockLocalPosition(advanced);
  const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
  let legalActions = initialLegalActions;
  const adapter = buildEngineAdapterMock(initial, {
    mutateLocal,
    getLegalActions: vi.fn(async () => buildLegalActionsResult({ actions: legalActions })),
    captureLocalCheckpoint: vi.fn().mockResolvedValue({ kind: "captured", context: after, state: { state: advanced } }),
    resumeLocalGame: vi.fn().mockImplementation(async () => ({
      kind: "installed",
      result: {
        snapshot: await adapter.getSnapshot(),
        presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
        eligible: [], persistence: { kind: "skipped" },
      },
    })),
  });
  useGameStore.setState({ gameMode: "ai" });
  await useGameStore.getState().resumeGame(gameId, adapter, { state: initial });
  adapter.getState.mockResolvedValue(advanced);
  // The post-cancel priority window has its own legal actions; a queued click is checked against them.
  legalActions = postCancelLegalActions;
  const pair = await adapter.getSnapshot();
  const receipt: LocalMutationResult = {
    kind: "completed",
    before,
    after,
    outcome: { status: "applied", result: { events: [CANCELLED], log_entries: [] } },
    pair: { kind: "read", snapshot: pair },
  };
  mutateLocal.mockImplementationOnce(async (_request, admission) => {
    admission.posted();
    admission.settled(receipt);
    return receipt;
  });
  return { adapter, after, advanced, before, mutateLocal, receipt };
}

async function settleMicrotasks(done: () => boolean): Promise<void> {
  for (let index = 0; index < 500 && !done(); index += 1) await Promise.resolve();
}

function watchDirector() {
  const played: AnimationStep[][] = [];
  const play = vi.spyOn(director, "play").mockImplementation(async ({ steps }) => {
    played.push([...steps]);
  });
  return {
    played,
    play,
    events: () => played.flat().flatMap(({ effects }) => effects.map(({ event }) => event)),
  };
}

describe("a cancelled cast reaches the animation pipeline", () => {
  it("normalizes SpellCastCancelled into a Director step on the local-WASM dispatch path", async () => {
    const { mutateLocal } = await ownedGameThatCancels("cancel-flight-dispatch");
    const { played, play, events } = watchDirector();

    await expect(dispatchActionWithOutcome({ type: "CancelCast" }, 0)).resolves.toEqual({ status: "applied" });
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));

    expect(mutateLocal).toHaveBeenCalledOnce();
    expect(play).toHaveBeenCalledOnce();
    expect(played).toHaveLength(1);
    expect(events()).toContainEqual(CANCELLED);
    // Presentation-only after the commit: flight pacing is kept, the step wait is zero.
    expect(played[0][0]?.duration).toBe(0);
    expect(played[0][0]?.effects[0]?.boardFlightPacing).toBe(1);
  });

  it("cancels and immediately casts again without waiting for the return flight", async () => {
    const { adapter, advanced, mutateLocal } = await ownedGameThatCancels("cancel-then-recast");
    const next = { ...advanced, turn_number: 3 };
    adapter.getState.mockResolvedValue(next);
    const secondPair = await adapter.getSnapshot();
    const secondReceipt: LocalMutationResult = {
      kind: "completed",
      before: mockLocalPosition(advanced),
      after: mockLocalPosition(next),
      outcome: { status: "applied", result: { events: [], log_entries: [] } },
      pair: { kind: "read", snapshot: secondPair },
    };
    mutateLocal.mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      admission.settled(secondReceipt);
      return secondReceipt;
    });
    vi.useFakeTimers();
    try {
      const cancelled = dispatchActionWithOutcome({ type: "CancelCast" }, 0);
      // The recast is dispatched while the cancel is still in flight, with no timer advanced.
      const recast = dispatchActionWithOutcome(RECAST, 0);
      await settleMicrotasks(() => useAnimationStore.getState().activeStep !== null);
      const active = useAnimationStore.getState().activeStep;
      expect(active).not.toBeNull();
      expect(active?.duration).toBe(0);
      expect(active?.effects).toHaveLength(1);
      expect(active?.effects[0]).toMatchObject({
        event: CANCELLED,
        duration: 0,
        boardFlightPacing: 1,
      });
      expect(mutateLocal).toHaveBeenCalledTimes(1);

      await vi.advanceTimersByTimeAsync(0);
      await settleMicrotasks(() => mutateLocal.mock.calls.length === 2 && isDispatchIdle());
      await expect(cancelled).resolves.toEqual({ status: "applied" });
      await expect(recast).resolves.toEqual({ status: "applied" });
      expect(mutateLocal).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("queues a different action behind a cancel and sends it against the post-cancel state", async () => {
    const { adapter, after, advanced, before, mutateLocal } = await ownedGameThatCancels(
      "cancel-then-pass",
      { postCancelLegalActions: [PASS_PRIORITY] },
    );
    const secondPair = await adapter.getSnapshot();
    const secondReceipt: LocalMutationResult = {
      kind: "completed",
      before: mockLocalPosition(advanced),
      after: mockLocalPosition(advanced),
      outcome: { status: "applied", result: { events: [], log_entries: [] } },
      pair: { kind: "read", snapshot: secondPair },
    };
    mutateLocal.mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      admission.settled(secondReceipt);
      return secondReceipt;
    });
    vi.useFakeTimers();
    try {
      const cancelled = dispatchActionWithOutcome({ type: "CancelCast" }, 0);
      const pass = dispatchActionWithOutcome(PASS_PRIORITY, 0);
      await settleMicrotasks(() => useAnimationStore.getState().activeStep !== null);

      const active = useAnimationStore.getState().activeStep;
      expect(active?.duration).toBe(0);
      expect(active?.effects.map(({ event }) => event)).toEqual([CANCELLED]);
      // (a) The queued pass does not reach the adapter while the cancel's presentation is active.
      expect(mutateLocal).toHaveBeenCalledTimes(1);
      expect(mutateLocal.mock.calls.map(([request]) => request.command)).toEqual([
        { kind: "action", actor: 0, action: { type: "CancelCast" } },
      ]);
      // The pass was not legal on the pre-cancel board.
      expect(useGameStore.getState().legalActions).not.toContainEqual(PASS_PRIORITY);

      await vi.advanceTimersByTimeAsync(0);
      await settleMicrotasks(() => mutateLocal.mock.calls.length === 2 && isDispatchIdle());

      // (b) Both mutations reached the engine, in dispatch order.
      expect(mutateLocal.mock.calls.map(([request]) => request.command)).toEqual([
        { kind: "action", actor: 0, action: { type: "CancelCast" } },
        { kind: "action", actor: 0, action: PASS_PRIORITY },
      ]);
      // (c) The queued action was revalidated against the post-cancel legal actions and position.
      expect(useGameStore.getState().legalActions).toContainEqual(PASS_PRIORITY);
      expect(before.position).not.toBe(after.position);
      expect(mutateLocal.mock.calls[1]?.[0].expectedPosition).toBe(after.position);
      // (d) Neither action was dropped or superseded.
      await expect(cancelled).resolves.toEqual({ status: "applied" });
      await expect(pass).resolves.toEqual({ status: "applied" });
    } finally {
      vi.useRealTimers();
    }
  });

  it("refuses a queued action that is no longer legal after the cancel instead of sending it stale", async () => {
    const { mutateLocal } = await ownedGameThatCancels("cancel-then-stale-choice", {
      initialLegalActions: [STALE_TARGET_CHOICE],
      postCancelLegalActions: [PASS_PRIORITY],
    });
    vi.useFakeTimers();
    try {
      const cancelled = dispatchActionWithOutcome({ type: "CancelCast" }, 0);
      const stale = dispatchActionWithOutcome(STALE_TARGET_CHOICE, 0);
      // The queued choice was legal on the board the click was made on.
      expect(useGameStore.getState().legalActions).toContainEqual(STALE_TARGET_CHOICE);
      await settleMicrotasks(() => useAnimationStore.getState().activeStep !== null);
      // The cancel reached the animation pipeline as its own presentation-only step.
      const active = useAnimationStore.getState().activeStep;
      expect(active).not.toBeNull();
      expect(active?.duration).toBe(0);
      expect(active?.effects.map(({ event }) => event)).toEqual([CANCELLED]);
      expect(active?.effects[0]).toMatchObject({
        event: CANCELLED,
        duration: 0,
        boardFlightPacing: 1,
      });
      expect(mutateLocal).toHaveBeenCalledTimes(1);

      await vi.advanceTimersByTimeAsync(0);
      await settleMicrotasks(() => isDispatchIdle());

      await expect(cancelled).resolves.toEqual({ status: "applied" });
      await expect(stale).resolves.toEqual({ status: "superseded", cause: "queue-dropped" });
      expect(mutateLocal).toHaveBeenCalledTimes(1);
      expect(mutateLocal.mock.calls.map(([request]) => request.command)).toEqual([
        { kind: "action", actor: 0, action: { type: "CancelCast" } },
      ]);
      expect(useGameStore.getState().legalActions).not.toContainEqual(STALE_TARGET_CHOICE);
    } finally {
      vi.useRealTimers();
    }
  });
});
