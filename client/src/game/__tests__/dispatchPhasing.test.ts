import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type EngineAdapter, type GameEvent, type LocalMutationResult } from "../../adapter/types.ts";
import { director } from "../../animation/director.ts";
import { usePhasingCues } from "../../animation/phasingCues.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import { bindLocalGame, claimLocalInstallation, submitLocalMutation, useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { dispatchActionWithOutcome, processRemoteUpdate } from "../dispatch.ts";

const PHASE_OUT: GameEvent = { type: "PermanentPhasedOut", data: { object_id: 7, indirect: false } };
const PHASE_IN: GameEvent = { type: "PermanentPhasedIn", data: { object_id: 7 } };

function board(out = false) {
  const card = gameObjectFactory.land().onBattlefield().withId(7).params({
    incarnation: 1,
    phase_status: out ? { status: "PhasedOut", cause: "Directly" } : { status: "PhasedIn" },
  }).build();
  return {
    state: gameStateFactory.withPlayers(0, 1).withObjects(card).build(),
    legalResult: buildLegalActionsResult(),
    seq: nextSnapshotSeq(),
  };
}

let previousSpeed: number;
beforeEach(() => {
  useGameStore.getState().reset();
  previousSpeed = usePreferencesStore.getState().animationSpeedMultiplier;
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  vi.useFakeTimers();
  useGameStore.getState().commitEngineSnapshot(board());
});

afterEach(() => {
  cancelPresentationTails();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: previousSpeed });
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("phasing at the dispatch publication boundary", () => {
  it("publishes the remote board after main's default phasing beat and only then starts the line", async () => {
    const play = vi.spyOn(director, "play");
    const next = board(true);
    const atCommit = vi.fn();
    const unsubscribe = useGameStore.subscribe((state) => {
      if (state.lastCommittedSeq === next.seq) atCommit(usePhasingCues.getState().has(7));
    });
    try {
      const run = processRemoteUpdate(next, [PHASE_OUT]);
      // Main's normalizer has no phasing rule: the report takes the default
      // 200 ms effects beat, as any other unlisted event does.
      expect(play).toHaveBeenCalledOnce();
      expect(play.mock.calls[0][0].steps).toMatchObject([
        { duration: 200, effects: [{ event: PHASE_OUT, duration: 200 }] },
      ]);
      await vi.advanceTimersByTimeAsync(199);
      expect(useGameStore.getState().gameState).not.toBe(next.state);
      expect(usePhasingCues.getState().has(7)).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      await run;
      expect(useGameStore.getState().gameState).toBe(next.state);
      expect(atCommit).toHaveBeenCalledWith(false);
      expect(usePhasingCues.getState().get(7)?.direction).toBe("out");
    } finally {
      unsubscribe();
    }
  });

  it.each([false, true])("only decorates a local action when its published board is the action's own (withheld=%s)", async (withheld) => {
    const pre = useGameStore.getState().gameState!;
    const next = board(true);
    const adapter = buildEngineAdapterMock(pre, {
      submitAction: vi.fn().mockResolvedValue({ events: [PHASE_OUT], ...(withheld ? { delivery: "withheld" } : {}) }),
      getSnapshot: vi.fn().mockResolvedValue(next),
    });
    useGameStore.setState({ adapter, waitingFor: pre.waiting_for, gameMode: "ai", aiSeatIds: [] });
    const outcome = dispatchActionWithOutcome({ type: "PassPriority" }, 0);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(200);
    expect(await outcome).toEqual(withheld ? { status: "superseded", cause: "state-withheld" } : { status: "applied" });
    expect(usePhasingCues.getState().has(7)).toBe(!withheld);
  });

  it.each(["canceled", "stale"])("decorates a typed local action after a %s transport slot", async (disposition) => {
    const initial = board();
    const before = mockLocalPosition(initial.state);
    const after = { ...before, position: `${before.position}:next` };
    const next = { ...board(true), localPosition: after };
    const stale: LocalMutationResult = { kind: "notApplied", disposition: "stale", before };
    const applied: LocalMutationResult = {
      kind: "completed", before, after,
      outcome: { status: "applied", result: { events: [PHASE_OUT] } },
      pair: { kind: "read", snapshot: next },
    };
    const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>(async (_, admission) => {
      admission.posted();
      admission.settled(applied);
      return applied;
    }).mockImplementationOnce(async (_, admission) => {
      admission.posted();
      if (disposition === "canceled") {
        admission.failed(false);
        throw new Error("canceled before application");
      }
      admission.settled(stale);
      return stale;
    });
    const adapter = buildEngineAdapterMock(initial.state, { mutateLocal });
    claimLocalInstallation(adapter);
    useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [] });
    useGameStore.getState().commitEngineSnapshot({ ...initial, localPosition: before });
    const binding = bindLocalGame(adapter, before)!;
    const action = { type: "PassPriority" } as const;
    const prior = submitLocalMutation(binding, { kind: "action", action, actor: 0 });
    if (disposition === "canceled") await expect(prior).rejects.toThrow("canceled before application");
    else await expect(prior).resolves.toEqual(stale);

    const outcome = dispatchActionWithOutcome(action, 0);
    // The typed local board publishes only after its dispatch's 200 ms phasing beat.
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(200);
    await expect(outcome).resolves.toEqual({ status: "applied" });
    expect(useGameStore.getState().gameState).toBe(next.state);
    expect(usePhasingCues.getState().get(7)).toMatchObject({ direction: "out", seq: next.seq });
  });

  it("leaves the main look when a new revision overtakes an animated update and refuses its commit", async () => {
    const next = board(true);
    const newer = board();
    vi.spyOn(director, "play").mockImplementationOnce(async () => {
      useGameStore.getState().commitEngineSnapshot(newer);
    });
    await processRemoteUpdate(next, [PHASE_OUT, { type: "LifeChanged", data: { player_id: 1, amount: -1 } }]);
    expect(useGameStore.getState().gameState).toBe(newer.state);
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });

  it("skips hidden and stale arrivals without dropping their history", async () => {
    const stale = board();
    const hidden = board(true);
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    await processRemoteUpdate(hidden, [PHASE_OUT]);
    vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    await processRemoteUpdate(stale, [PHASE_IN]);
    expect(useGameStore.getState().gameState).toBe(hidden.state);
    expect(useGameStore.getState().eventHistory).toEqual(expect.arrayContaining([PHASE_OUT, PHASE_IN]));
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });

  it("commits a visible merged tail without giving its newest phasing event a line", async () => {
    let release!: () => void;
    const playback = new Promise<void>((resolve) => { release = resolve; });
    vi.spyOn(director, "play").mockReturnValueOnce(playback);
    const first = processRemoteUpdate(board(), [{ type: "LifeChanged", data: { player_id: 1, amount: -1 } }]);
    const queued = Array.from({ length: 4 }, () => processRemoteUpdate(board(), [PHASE_IN]));
    const next = board(true);
    const merged = processRemoteUpdate(next, [PHASE_OUT]);
    release();
    // The first three queued updates still play the default phasing beat; the
    // fourth holds the merged tail and commits without animating.
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(3 * 200);
    await Promise.all([first, ...queued, merged]);
    expect(useGameStore.getState().gameState).toBe(next.state);
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });
});
