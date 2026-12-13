/**
 * Follow-up ledger N14 / FOLLOWUPS.md (2026-12-08, #11881 round 4): three
 * `dispatchInteraction` callers — `AttachmentFan.tsx`, `LoopShortcutModal.tsx`
 * and `LibraryTopArrangementModal` (`cardChoice/libraryModals.tsx`) — call it
 * straight from a click handler, with no regard for `dispatch.ts`'s own
 * serialization mutex (`isAnimating` / `pendingQueue`, see
 * `dispatchActionInternal`). Every OTHER local dispatch goes through that
 * mutex, Pass turn included: `dispatchPassTurnInteraction` queues its
 * submission behind it exactly like an ordinary `GameAction`
 * (`dispatchTurnControlPayCostQueue.test.ts` is the properly-queued anchor
 * for an ordinary action; `dispatchPassTurnInteraction` is the anchor for an
 * interaction response specifically — the same defect this ledger item names
 * was already fixed for Pass turn, just not for these three).
 *
 * The plain `dispatchInteraction` skipped all of that: it called
 * `adapter.submitInteraction` and `adapter.getSnapshot` unconditionally, so a
 * submission fired from one of those three components while another
 * dispatch's animation window was open reached the engine and committed its
 * own (newer) snapshot seq BEFORE the in-flight dispatch's own commit landed.
 * `commitEngineSnapshot`'s revision gate (`snapshot.seq >= lastCommittedSeq`,
 * gameStore.ts) then drops the in-flight dispatch's own gameState/waitingFor
 * update as stale — its result is never shown, even though it already
 * "happened" on the engine. This test drives the REAL `dispatchInteraction`
 * (not mocked) to prove the ordering gap.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  EngineAdapter,
  EngineSnapshot,
  GameAction,
  SubmitResult,
} from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import type { InteractionChoiceId, InteractionId, InteractionSubmission } from "../../adapter/generated/interaction";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { dispatchAction, dispatchInteraction } from "../dispatch";

const PRIORITY = buildPriorityWaitingFor({ data: { player: 0 } });

// A standing local action (`isStandingLocalAction` in dispatch.ts): no
// Priority-pass binding or PassTurnInteraction special-casing to route
// around, so this exercises exactly the ordinary submitAction/getSnapshot
// path an interaction submission must queue behind.
const ACTION_A: GameAction = { type: "SetMayTriggerAutoChoice", data: { op: { type: "ClearAll" } } };

const STATE = buildGameState({
  waiting_for: PRIORITY,
  active_player: 0,
  priority_player: 0,
  turn_number: 1,
});

const LEGAL = buildLegalActionsResult({ actions: [ACTION_A] });

const SUBMISSION: InteractionSubmission = {
  interactionId: "fan-interaction" as InteractionId,
  response: { type: "choose", data: { choiceId: "fan-408" as InteractionChoiceId } },
};

const baseAdapter = (): Pick<
  EngineAdapter,
  "initialize" | "initializeGame" | "restoreState" | "dispose"
> => ({
  initialize: vi.fn().mockResolvedValue(undefined),
  initializeGame: vi.fn().mockResolvedValue({ events: [] } as SubmitResult),
  restoreState: vi.fn(),
  dispose: vi.fn(),
});

function seedStore(adapter: EngineAdapter): void {
  useGameStore.setState({
    gameId: null,
    gameMode: "local",
    adapter,
    gameState: STATE,
    waitingFor: PRIORITY,
    legalActions: [ACTION_A],
    events: [],
    eventHistory: [],
    logHistory: [],
    nextLogSeq: 0,
    stateHistory: [],
    turnCheckpoints: [],
    lastCommittedSeq: 0,
  });
}

describe("dispatchInteraction queue ordering (follow-up ledger N14)", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    // A non-zero multiplier keeps a real animation window open across the
    // second dispatch call — the window a correctly-queued caller would wait
    // behind, same technique as dispatchTurnControlPayCostQueue.test.ts.
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("does not reach the engine before an in-flight action's own commit lands", async () => {
    let lastCommittedSeqWhenInteractionReachedEngine: number | null = null;
    const adapter: EngineAdapter = {
      ...baseAdapter(),
      submitAction: vi.fn(async (): Promise<SubmitResult> => ({
        // A non-empty, non-trivial event opens a real (fake-timer) animation
        // window, exactly like the PayCost regression's LifeChanged event.
        events: [{ type: "LifeChanged", data: { player_id: 0, amount: -1 } }],
        log_entries: [],
      })),
      getState: vi.fn(async () => STATE),
      getLegalActions: vi.fn(async () => LEGAL),
      getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => ({
        state: STATE,
        legalResult: LEGAL,
        seq: nextSnapshotSeq(),
      })),
      submitInteraction: vi.fn(async (): Promise<SubmitResult> => {
        // Recorded the instant the submission reaches the engine — before
        // this call, a correctly-queued caller must have waited for the
        // in-flight action's own commit (lastCommittedSeq > 0).
        lastCommittedSeqWhenInteractionReachedEngine = useGameStore.getState().lastCommittedSeq;
        return { events: [], log_entries: [] };
      }),
    };
    seedStore(adapter);

    // P0's standing-action dispatch. The engine answers immediately, but the
    // LifeChanged event opens an animation window (mutex held) before the
    // commit lands.
    const actionDispatch = dispatchAction(ACTION_A, 0);
    await vi.advanceTimersByTimeAsync(0);
    // The action's own commit has NOT happened yet: this is the window a
    // properly-queued caller is held behind.
    expect(useGameStore.getState().lastCommittedSeq).toBe(0);

    // Exactly what AttachmentFan.handlePick / LoopShortcutModal.handleConfirm /
    // LibraryTopArrangementModal.confirm do: dispatch the interaction straight
    // away, with no regard for the mutex the action above is holding.
    const interactionDispatch = dispatchInteraction(SUBMISSION, 0);

    await vi.runAllTimersAsync();
    await actionDispatch;
    await interactionDispatch;

    expect(adapter.submitInteraction).toHaveBeenCalledTimes(1);
    // THE regression: queued correctly, the interaction reaches the engine
    // only after the in-flight action's own commit (lastCommittedSeq >= 1).
    // Bypassing the queue, it reaches the engine while lastCommittedSeq is
    // still 0 — captured BEFORE dispatchAction's own commit, so its result is
    // dropped by the revision gate the instant it finally lands.
    expect(lastCommittedSeqWhenInteractionReachedEngine).toBeGreaterThanOrEqual(1);
  });
});
