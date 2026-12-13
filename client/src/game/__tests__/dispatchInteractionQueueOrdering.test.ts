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
  GameEvent,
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
import { dispatchAction, dispatchInteraction, processRemoteUpdate } from "../dispatch";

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

  /**
   * Matt's review of #12108 (2026-12-13), F1: closing the race above by
   * holding the mutex across `dispatchInteraction`'s whole call introduced a
   * new one. A browser P2P host's own AI follow-up (`p2p-adapter.ts`'s
   * `runAiLoop`) publishes its own `stateChanged` frame — via
   * `processRemoteUpdate`, same as any opponent update — while
   * `adapter.submitInteraction` above is still in flight. With the mutex
   * already held for this interaction, that frame used to queue and then get
   * dropped: by the time it was finally drained, this interaction's own
   * (chronologically later) `getSnapshot`/commit had already advanced
   * `lastCommittedSeq` past it, so the revision gate rejected it as stale —
   * no event notice, no animation, for the AI's own move.
   */
  it("still presents a browser P2P host's AI follow-up frame published during the interaction", async () => {
    const aiEvent: GameEvent = { type: "LifeChanged", data: { player_id: 1, amount: -1 } };
    let aiSnapshotSeq = -1;
    let interactionSnapshotSeq = -1;
    const committedSeqs: number[] = [];
    const presentedAtCommit: boolean[] = [];
    let previousCommittedSeq = 0;

    const adapter: EngineAdapter = {
      ...baseAdapter(),
      submitAction: vi.fn(async (): Promise<SubmitResult> => ({ events: [], log_entries: [] })),
      getState: vi.fn(async () => STATE),
      getLegalActions: vi.fn(async () => LEGAL),
      submitInteraction: vi.fn(async (): Promise<SubmitResult> => {
        // Mirrors `p2p-adapter.ts`'s `submitInteraction`: its own
        // `runAiLoop()` publishes the AI's move via the host's `stateChanged`
        // listener (`GameProvider.tsx`'s `wireP2PEvents`) before this call's
        // own promise resolves. Not awaited by the adapter, exactly like the
        // real listener's `processRemoteUpdate(...).catch(...)`.
        aiSnapshotSeq = nextSnapshotSeq();
        void processRemoteUpdate({ state: STATE, legalResult: LEGAL, seq: aiSnapshotSeq }, [aiEvent]);
        return { events: [], log_entries: [] };
      }),
      getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => {
        interactionSnapshotSeq = nextSnapshotSeq();
        return { state: STATE, legalResult: LEGAL, seq: interactionSnapshotSeq };
      }),
    };
    seedStore(adapter);

    const unsubscribe = useGameStore.subscribe(() => {
      const state = useGameStore.getState();
      if (state.lastCommittedSeq !== previousCommittedSeq) {
        committedSeqs.push(state.lastCommittedSeq);
        // Set in the same `commitEngineSnapshot` write as `lastCommittedSeq`
        // (gameStore.ts): true only for an accepted commit whose events were
        // actually handed to the animation/notice pipeline, not merely
        // accepted into state. Matt's "Closes when" asked for the follow-up
        // announcement and animation to still run, not just the commit to
        // land — this is what tells the two apart.
        presentedAtCommit.push(state.eventsPresented);
        previousCommittedSeq = state.lastCommittedSeq;
      }
    });

    // Started, not awaited yet: with fake timers installed, `dispatchInteraction`'s
    // own animation window (`director.play`, inside the drained AI follow-up and
    // again for this interaction's own commit) never resolves until the timer
    // queue is advanced below — same ordering as the dispatchAction/dispatchInteraction
    // pair above.
    const interactionDispatch = dispatchInteraction(SUBMISSION, 0);
    await vi.runAllTimersAsync();
    const outcome = await interactionDispatch;
    unsubscribe();

    expect(outcome).toEqual({ status: "applied" });
    expect(aiSnapshotSeq).toBeGreaterThan(0);
    expect(interactionSnapshotSeq).toBeGreaterThan(aiSnapshotSeq);
    // Both commits landed, in arrival order: the AI's own follow-up accepted
    // on its own (lower) seq first, never superseded by this interaction's
    // own (higher, chronologically later) commit.
    expect(committedSeqs).toEqual([aiSnapshotSeq, interactionSnapshotSeq]);
    // ...and both actually reached presentation (the event notice/animation
    // Matt asked for) — not merely accepted into state while skipped as
    // hidden-tab or already-stale.
    expect(presentedAtCommit).toEqual([true, true]);
  });

  /**
   * DeepSeek review of the F1 fix above (2026-12-13): the drain loop that
   * presents a leading run of queued AI follow-up frames stops at the first
   * non-"remote" entry. `dispatchInteraction`'s own queue branch has no
   * duplicate suppression (unlike the "local" branch's `actionsEqual` check
   * a few lines up in this file) — a double-click on the same pick (the
   * original N14 trigger) queues a second "interaction" entry while the
   * first is still in flight. If that lands ahead of the AI's own frame in
   * `pendingQueue`, a drain that stops at the first non-remote entry never
   * reaches it, reproducing F1 behind a one-line-different trigger. The
   * drain must walk past (not stop at, and not remove) a non-remote entry to
   * reach a "remote" one behind it.
   */
  it("still presents the AI follow-up frame when a second interaction is queued ahead of it in the same window", async () => {
    const aiEvent: GameEvent = { type: "LifeChanged", data: { player_id: 1, amount: -1 } };
    let aiSnapshotSeq = -1;
    let firstInteractionSeq = -1;
    let secondInteractionSeq = -1;
    const committedSeqs: number[] = [];
    let previousCommittedSeq = 0;
    let submitInteractionCalls = 0;

    const adapter: EngineAdapter = {
      ...baseAdapter(),
      submitAction: vi.fn(async (): Promise<SubmitResult> => ({ events: [], log_entries: [] })),
      getState: vi.fn(async () => STATE),
      getLegalActions: vi.fn(async () => LEGAL),
      submitInteraction: vi.fn(async (): Promise<SubmitResult> => {
        submitInteractionCalls += 1;
        if (submitInteractionCalls === 1) {
          // The "double-click": started, not awaited — exactly what a second
          // click handler does. `isAnimating` is already true (this very
          // call is running inside it), so this lands a "interaction" entry
          // in `pendingQueue` synchronously, ahead of the AI frame below.
          void dispatchInteraction(SUBMISSION, 0);
          aiSnapshotSeq = nextSnapshotSeq();
          void processRemoteUpdate({ state: STATE, legalResult: LEGAL, seq: aiSnapshotSeq }, [aiEvent]);
        }
        return { events: [], log_entries: [] };
      }),
      getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => {
        const seq = nextSnapshotSeq();
        if (submitInteractionCalls === 1) firstInteractionSeq = seq;
        else secondInteractionSeq = seq;
        return { state: STATE, legalResult: LEGAL, seq };
      }),
    };
    seedStore(adapter);

    const unsubscribe = useGameStore.subscribe(() => {
      const seq = useGameStore.getState().lastCommittedSeq;
      if (seq !== previousCommittedSeq) {
        committedSeqs.push(seq);
        previousCommittedSeq = seq;
      }
    });

    const interactionDispatch = dispatchInteraction(SUBMISSION, 0);
    await vi.runAllTimersAsync();
    await interactionDispatch;
    unsubscribe();

    expect(adapter.submitInteraction).toHaveBeenCalledTimes(2);
    expect(aiSnapshotSeq).toBeGreaterThan(0);
    // The AI frame still committed, ahead of both interactions' own (later)
    // snapshots — not left queued-then-dropped-as-stale behind the second
    // interaction's own entry.
    expect(committedSeqs).toEqual([aiSnapshotSeq, firstInteractionSeq, secondInteractionSeq]);
  });
});
