import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../adapter/types";
import { audioManager } from "../../audio/AudioManager";
import { useAnimationStore } from "../../stores/animationStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildGameState, buildStackEntry } from "../../test/factories/gameStateFactory";
import { resetStackThroughput } from "../../utils/stackThroughput";
import { abandonPendingDispatches } from "../../game/dispatch";
import { director, PRESENT_GRACE_MS } from "../director";
import { stepLandings } from "../stepLandings";
import { normalizeEvents } from "../eventNormalizer";
import { trackFlight } from "../presentationTail";
import type { AnimationStep } from "../types";

/** One presentation step as `normalizeEvents` produces it: a life change, 1 SFX. */
function step(duration: number): AnimationStep {
  return {
    duration,
    effects: [
      { event: { type: "LifeChanged", data: { player_id: 1, amount: -1 } }, duration },
    ],
  };
}

function stateWithStack(size = 0) {
  return buildGameState({
    stack: Array.from({ length: size }, (_, index) => buildStackEntry({ id: index + 1 })),
  });
}

function drawStep(): AnimationStep {
  return normalizeEvents([
    { type: "ZoneChanged", data: { object_id: 7, from: "Library", to: "Hand" } },
    { type: "CardDrawn", data: { object_id: 7, player_id: 1, nth_in_turn: 1, nth_in_step: 1 } },
    { type: "ZoneChanged", data: { object_id: 8, from: "Library", to: "Hand" } },
    { type: "CardDrawn", data: { object_id: 8, player_id: 1, nth_in_turn: 2, nth_in_step: 2 } },
  ])[0];
}

function setDocumentHidden(hidden: boolean): void {
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
}

/** Track settlement without awaiting, so "not yet" is observable. */
function track(settled: Promise<void>): { done: () => boolean } {
  let done = false;
  void settled.then(() => {
    done = true;
  });
  return { done: () => done };
}

describe("director", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    resetStackThroughput();
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    useAnimationStore.getState().clearQueue();
  });

  afterEach(() => {
    director.abandon();
    useAnimationStore.getState().clearQueue();
    setDocumentHidden(false);
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it.each([1, 0.5, 2])("play resolves after the total beat time at pace %s", async (pace) => {
    usePreferencesStore.setState({ animationSpeedMultiplier: pace });
    const run = director.play({ steps: [step(200), step(300)], snapshotSeq: 1, state: stateWithStack() });
    const settlement = track(run);

    await vi.advanceTimersByTimeAsync(500 * pace - 1);
    expect(settlement.done()).toBe(false);

    await vi.advanceTimersByTimeAsync(1);
    await run;
    expect(settlement.done()).toBe(true);
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });

  it("applies pace once: speed × stack pressure", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0.5 });
    // 12 entries is Elevated stack pressure (×0.5), so the applied pace is 0.25.
    const run = director.play({ steps: [step(200), step(300)], snapshotSeq: 1, state: stateWithStack(12) });
    expect(useAnimationStore.getState().pace).toBe(0.25);
    const settlement = track(run);

    // 500 ms × 0.25 = 125 ms. A double application would have finished at 31.25 ms.
    await vi.advanceTimersByTimeAsync(124);
    expect(settlement.done()).toBe(false);

    await vi.advanceTimersByTimeAsync(1);
    await run;
    expect(settlement.done()).toBe(true);
  });

  it("skip('all') settles at once and plays no further SFX", async () => {
    const sfx = vi.spyOn(audioManager, "playSfxForStep");
    const run = director.play({ steps: [step(300), step(300), step(300)], snapshotSeq: 1, state: stateWithStack() });
    const played = sfx.mock.calls.length;
    expect(played).toBe(1);

    director.skip("all");
    await run;
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(useAnimationStore.getState().queue).toEqual([]);

    await vi.runAllTimersAsync();
    expect(sfx.mock.calls.length).toBe(played);
  });

  it("skip('block') advances exactly one beat", async () => {
    const run = director.play({ steps: [step(300), step(300)], snapshotSeq: 1, state: stateWithStack() });
    const first = useAnimationStore.getState().activeStep;

    director.skip("block");
    const second = useAnimationStore.getState().activeStep;
    expect(second).not.toBeNull();
    expect(second).not.toBe(first);

    director.skip("block");
    await run;
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });

  it("speed 0 fires every SFX at once and queues nothing", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const sfx = vi.spyOn(audioManager, "playSfxForStep");
    const steps = [step(300), step(200)];

    await director.play({ steps, snapshotSeq: 1, state: stateWithStack() });

    expect(sfx).toHaveBeenCalledTimes(2);
    expect(sfx.mock.calls[0][0]).toEqual(steps[0].effects);
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(useAnimationStore.getState().queue).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("plays all four CardDrawn cues of a 4-card draw when only slot 0 is shown", async () => {
    const detach = director.attachPresenter();
    try {
      const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
      const events: GameEvent[] = [7, 8, 9, 10].flatMap((object_id, index) => [
        { type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand" } },
        { type: "CardDrawn", data: { object_id, player_id: 0, nth_in_turn: index + 1, nth_in_step: index + 1 } },
      ]);
      const [step] = normalizeEvents(events);
      const run = director.play({ steps: [step], snapshotSeq: 1, state: stateWithStack() });
      const active = useAnimationStore.getState().activeStep!;
      // Only slot 0 flies, so the beat ends at 300 ms, before the fourth
      // hidden draw's 360 ms cue.
      director.presented(active, { drawsFlew: true, drawWaitMs: 300 });
      await vi.advanceTimersByTimeAsync(300);
      await run;
      expect(sfx.mock.calls.filter(([kind]) => kind === "CardDrawn"))
        .toEqual([["CardDrawn", 1], ["CardDrawn", 1], ["CardDrawn", 1], ["CardDrawn", 1]]);
    } finally {
      detach();
    }
  });

  it("starts draw cues with the presenter and follows the paced launch times", async () => {
    const detach = director.attachPresenter();
    try {
      const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
      usePreferencesStore.setState({ animationSpeedMultiplier: 0.5 });
      const run = director.play({ steps: [drawStep()], snapshotSeq: 1, state: stateWithStack() });
      await vi.advanceTimersByTimeAsync(10);
      expect(sfx).not.toHaveBeenCalled();
      director.presented(useAnimationStore.getState().activeStep!);
      expect(sfx).toHaveBeenCalledExactlyOnceWith("CardDrawn", 1);
      await vi.advanceTimersByTimeAsync(59);
      expect(sfx).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(1);
      expect(sfx.mock.calls).toEqual([["CardDrawn", 1], ["CardDrawn", 1]]);
      await vi.advanceTimersByTimeAsync(225);
      await run;
    } finally {
      detach();
    }
  });

  it.each(["instant speed", "reduced motion"])("settles an active draw without its old timer at %s", async (setting) => {
    const motion = new EventTarget();
    let reduced = false;
    Object.defineProperty(motion, "matches", { get: () => reduced });
    vi.stubGlobal("matchMedia", () => motion);
    const detach = director.attachPresenter();
    try {
      const cancel = vi.fn();
      trackFlight(1, cancel);
      const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
      const run = director.play({ steps: [drawStep()], snapshotSeq: 1, state: stateWithStack() });
      const settlement = track(run);
      director.presented(useAnimationStore.getState().activeStep!);
      await vi.advanceTimersByTimeAsync(10);
      expect(settlement.done()).toBe(false);

      if (setting === "instant speed") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      else {
        reduced = true;
        motion.dispatchEvent(Object.assign(new Event("change"), { matches: true }));
      }
      await vi.advanceTimersByTimeAsync(0);
      expect(settlement.done()).toBe(true);
      expect(cancel).toHaveBeenCalledOnce();
      expect(sfx.mock.calls, "the second card still sounds").toEqual([["CardDrawn", 1], ["CardDrawn", 1]]);
      await vi.runAllTimersAsync();
      expect(sfx).toHaveBeenCalledTimes(2);
    } finally {
      detach();
      vi.unstubAllGlobals();
    }
  });

  it("gives a draw no time when no hand on screen could take its card, and still sounds it", async () => {
    const detach = director.attachPresenter();
    try {
      const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
      const run = director.play({ steps: [drawStep(), drawAndHit()], snapshotSeq: 1, state: stateWithStack() });
      director.presented(useAnimationStore.getState().activeStep!, { drawsFlew: false });
      expect(sfx.mock.calls, "both cards sound together, once").toEqual([["CardDrawn", 1.3]]);
      await vi.advanceTimersByTimeAsync(0);
      const mixed = useAnimationStore.getState().activeStep!;
      expect(mixed.effects).toHaveLength(3);
      const settlement = track(run);
      stepLandings(mixed.effects).presentLife(mixed.effects.at(-1)!, () => {});
      director.presented(mixed, { drawsFlew: false });
      await vi.advanceTimersByTimeAsync(299);
      expect(settlement.done()).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      await run;
    } finally {
      detach();
    }
  });

  it("keeps the beats queued behind a draw that speed zero settles", async () => {
    const run = director.play({ steps: [drawStep(), step(300)], snapshotSeq: 1, state: stateWithStack() });
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    await vi.advanceTimersByTimeAsync(0);
    expect(useAnimationStore.getState().activeStep).toMatchObject(step(300));
    await vi.runAllTimersAsync();
    await run;
  });

  const drawAndHit = () => {
    const draw = drawStep();
    return { duration: draw.duration, effects: [...draw.effects, ...step(300).effects] };
  };

  it("waits out the rest of a beat whose draw speed zero cuts", async () => {
    const mixed = drawAndHit();
    expect(mixed.duration).toBeGreaterThan(300);
    const run = director.play({ steps: [mixed], snapshotSeq: 1, state: stateWithStack() });
    const settlement = track(run);
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    await vi.advanceTimersByTimeAsync(299);
    expect(settlement.done()).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    await run;
  });

  it("keeps the presenter's grace for the rest of a beat it has not reported", async () => {
    const detach = director.attachPresenter();
    try {
      const run = director.play({ steps: [drawAndHit()], snapshotSeq: 1, state: stateWithStack() });
      const settlement = track(run);
      await vi.advanceTimersByTimeAsync(400);
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      await vi.advanceTimersByTimeAsync(0);
      expect(settlement.done()).toBe(false);
      const active = useAnimationStore.getState().activeStep!;
      stepLandings(active.effects).presentLife(active.effects.at(-1)!, () => {});
      director.presented(active);
      await vi.advanceTimersByTimeAsync(299);
      expect(settlement.done()).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      expect(settlement.done()).toBe(true);
      await run;
    } finally {
      detach();
    }
  });

  it("cancels the outstanding draw handoff when reduced motion changes after the last beat", async () => {
    const motion = new EventTarget();
    Object.defineProperty(motion, "matches", { value: false });
    vi.stubGlobal("matchMedia", () => motion);
    const release = useAnimationStore.getState().holdDrawVeil(7);
    const finish = trackFlight(1, release);
    try {
      const run = director.play({ steps: [drawStep()], snapshotSeq: 1, state: stateWithStack() });
      await vi.runAllTimersAsync();
      await run;
      expect(useAnimationStore.getState().activeStep).toBeNull();
      expect(useAnimationStore.getState().drawVeils.has(7)).toBe(true);

      motion.dispatchEvent(Object.assign(new Event("change"), { matches: true }));
      expect(useAnimationStore.getState().drawVeils.has(7)).toBe(false);
    } finally {
      release();
      finish();
      vi.unstubAllGlobals();
    }
  });

  it("queues nothing when the tab is hidden at entry", async () => {
    setDocumentHidden(true);
    const sfx = vi.spyOn(audioManager, "playSfxForStep");

    await director.play({ steps: [step(300)], snapshotSeq: 1, state: stateWithStack() });

    expect(sfx).not.toHaveBeenCalled();
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(useAnimationStore.getState().queue).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("resolves play() when the tab hides mid-play and plays no later SFX", async () => {
    const sfx = vi.spyOn(audioManager, "playSfxForStep");
    const run = director.play({ steps: [step(300), step(300)], snapshotSeq: 1, state: stateWithStack() });
    await vi.advanceTimersByTimeAsync(10);
    const played = sfx.mock.calls.length;

    setDocumentHidden(true);
    document.dispatchEvent(new Event("visibilitychange"));
    await run;

    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(useAnimationStore.getState().queue).toEqual([]);
    await vi.runAllTimersAsync();
    expect(sfx.mock.calls.length).toBe(played);
  });

  it("abandon() resolves an in-flight play()", async () => {
    const run = director.play({ steps: [step(300), step(300)], snapshotSeq: 1, state: stateWithStack() });
    const settlement = track(run);
    await vi.advanceTimersByTimeAsync(10);
    expect(settlement.done()).toBe(false);

    director.abandon();
    await run;
    expect(settlement.done()).toBe(true);
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });

  it("plays no step SFX for a slam-deferred hit", async () => {
    const sfx = vi.spyOn(audioManager, "playSfxForStep");
    const hit: AnimationStep = {
      duration: 300,
      effects: [{
        event: {
          type: "DamageDealt",
          data: { source_id: 1, target: { Player: 1 }, amount: 2, is_combat: true },
        },
        duration: 300,
      }],
    };
    const run = director.play({ steps: [hit], snapshotSeq: 1, state: stateWithStack() });
    await vi.advanceTimersByTimeAsync(300);
    await run;
    expect(sfx).not.toHaveBeenCalled();
  });

  it("fires a presenter cue due at the beat's end before advancing, however late it presents", async () => {
    const detach = director.attachPresenter();
    const run = director.play({ steps: [step(300)], snapshotSeq: 1, state: stateWithStack() });
    const active = useAnimationStore.getState().activeStep!;

    // The render lands 400 ms late, past the beat's own duration.
    await vi.advanceTimersByTimeAsync(400);
    expect(useAnimationStore.getState().activeStep).toBe(active);
    let activeAtCue: unknown;
    setTimeout(() => {
      activeAtCue = useAnimationStore.getState().activeStep;
    }, 300);
    stepLandings(active.effects).presentLife(active.effects[0], () => {});
    director.presented(active);

    await vi.advanceTimersByTimeAsync(300);
    await run;
    expect(activeAtCue).toBe(active);
    detach();
  });

  it("still settles when an attached presenter never reports the step", async () => {
    const detach = director.attachPresenter();
    const run = director.play({ steps: [step(300)], snapshotSeq: 1, state: stateWithStack() });
    const settlement = track(run);

    await vi.advanceTimersByTimeAsync(300 + PRESENT_GRACE_MS - 1);
    expect(settlement.done()).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    await run;
    expect(settlement.done()).toBe(true);
    detach();
  });

  it("hiding an idle tab keeps a flight veil", () => {
    useAnimationStore.getState().veilFlight(7);
    setDocumentHidden(true);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(7)).toBe(true);
  });

  it("abandoning dispatches settles play(), unless a finished game keeps its presentation", async () => {
    const run = director.play({ steps: [step(300)], snapshotSeq: 1, state: stateWithStack() });
    const settlement = track(run);

    abandonPendingDispatches({ keepPresentation: true });
    await vi.advanceTimersByTimeAsync(0);
    expect(settlement.done()).toBe(false);
    expect(useAnimationStore.getState().activeStep).not.toBeNull();

    abandonPendingDispatches();
    await run;
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });

  it("abandon() leaves a flight veil to the effect still drawing it", () => {
    useAnimationStore.getState().veilFlight(7);
    director.abandon();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(7)).toBe(true);
  });

  it("advances a steps array enqueued directly into the store, without SFX", async () => {
    const sfx = vi.spyOn(audioManager, "playSfxForStep");
    useAnimationStore.getState().enqueueSteps([step(300)], 1);
    expect(useAnimationStore.getState().activeStep).not.toBeNull();

    await vi.advanceTimersByTimeAsync(299);
    expect(useAnimationStore.getState().activeStep).not.toBeNull();

    await vi.advanceTimersByTimeAsync(1);
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(sfx).not.toHaveBeenCalled();
  });

  it("records the newest presentation snapshot a kept abandon strands", async () => {
    const run = director.play({ steps: [step(200)], snapshotSeq: 7, state: stateWithStack() });
    // The step drains first; its flights may still be drawing when the game
    // ends, so the abandoned snapshot must be remembered past the queue.
    await vi.advanceTimersByTimeAsync(200 + PRESENT_GRACE_MS);
    await run;
    expect(useAnimationStore.getState().activeStep).toBeNull();

    abandonPendingDispatches({ keepPresentation: true });

    expect(useAnimationStore.getState().abandonedSnapshotSeq).toBeGreaterThanOrEqual(7);
  });

  it("marks the snapshot abandoned when the presentation is dropped too", () => {
    useAnimationStore.getState().enqueueSteps([step(200)], 8);
    abandonPendingDispatches();
    expect(useAnimationStore.getState().abandonedSnapshotSeq).toBeGreaterThanOrEqual(8);
  });

  it("hiding an active presentation drops its steps and keeps its flight veil", async () => {
    const run = director.play({ steps: [step(300)], snapshotSeq: 9, state: stateWithStack() });
    useAnimationStore.getState().veilFlight(7);

    setDocumentHidden(true);
    document.dispatchEvent(new Event("visibilitychange"));
    await run;

    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(7)).toBe(true);
    // The action still commits, so its snapshot is not abandoned.
    expect(useAnimationStore.getState().abandonedSnapshotSeq).toBeLessThan(9);
  });
});
