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
async function ownedGameThatCancels(gameId: string) {
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  useGameStore.getState().reset();
  const { initial, advanced } = states();
  const before = mockLocalPosition(initial);
  const after = mockLocalPosition(advanced);
  const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
  const adapter = buildEngineAdapterMock(initial, {
    mutateLocal,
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
  // The post-cancel priority window can cast again; a queued recast is checked against it.
  adapter.getLegalActions.mockResolvedValue(buildLegalActionsResult({ actions: [RECAST] }));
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
});
