import { describe, it, expect, beforeEach, vi } from "vitest";
import { flightVeilCovers, useAnimationStore } from "../animationStore";
import type { AnimationStep } from "../../animation/types";
import type { GameEvent } from "../../adapter/types";

describe("animationStore", () => {
  beforeEach(() => {
    useAnimationStore.getState().clearQueue();
  });

  const makeStep = (duration = 300): AnimationStep => ({
    effects: [{ event: { type: "DamageDealt", data: { amount: 3 } } as GameEvent, duration }],
    duration,
  });

  describe("enqueueSteps", () => {
    it("promotes first step to activeStep when idle", () => {
      const steps = [makeStep(300), makeStep(400)];
      useAnimationStore.getState().enqueueSteps(steps, 1);

      const state = useAnimationStore.getState();
      expect(state.activeStep).toEqual(expect.objectContaining(steps[0]));
      expect(state.queue).toHaveLength(1);
      expect(state.isPlaying).toBe(true);
    });

    it("stamps each step with the snapshot it animates", () => {
      useAnimationStore.getState().enqueueSteps([makeStep(), makeStep()], 3);
      useAnimationStore.getState().enqueueSteps([makeStep()], 4);

      const seqs = [useAnimationStore.getState().activeStep?.snapshotSeq];
      useAnimationStore.getState().advanceStep();
      seqs.push(useAnimationStore.getState().activeStep?.snapshotSeq);
      useAnimationStore.getState().advanceStep();
      seqs.push(useAnimationStore.getState().activeStep?.snapshotSeq);
      expect(seqs).toEqual([3, 3, 4]);
    });

    it("appends to queue when already playing", () => {
      useAnimationStore.getState().enqueueSteps([makeStep()], 1);
      useAnimationStore.getState().enqueueSteps([makeStep(), makeStep()], 1);

      const state = useAnimationStore.getState();
      expect(state.activeStep).toBeTruthy();
      expect(state.queue).toHaveLength(2);
    });
  });

  describe("veilObjects", () => {
    it("hides objects only for the step that veiled them", () => {
      useAnimationStore.getState().enqueueSteps([makeStep(), makeStep()], 1);
      useAnimationStore.getState().veilObjects([10, 11]);
      expect([...useAnimationStore.getState().veiledObjectIds]).toEqual([10, 11]);

      useAnimationStore.getState().advanceStep();
      expect(useAnimationStore.getState().veiledObjectIds.size).toBe(0);
    });

    it("never outlives the queue", () => {
      useAnimationStore.getState().enqueueSteps([makeStep()], 1);
      useAnimationStore.getState().veilObjects([10]);
      useAnimationStore.getState().advanceStep();
      expect(useAnimationStore.getState().veiledObjectIds.size).toBe(0);

      useAnimationStore.getState().enqueueSteps([makeStep()], 1);
      useAnimationStore.getState().veilObjects([12]);
      useAnimationStore.getState().clearQueue();
      expect(useAnimationStore.getState().veiledObjectIds.size).toBe(0);
    });
  });

  describe("flight veil", () => {
    it("survives every step advance, including the one that empties the queue", () => {
      useAnimationStore.getState().enqueueSteps([makeStep(), makeStep()], 1);
      useAnimationStore.getState().veilFlight(7);

      useAnimationStore.getState().advanceStep();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(7)).toBe(true);

      useAnimationStore.getState().advanceStep();
      expect(useAnimationStore.getState().activeStep).toBeNull();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(7)).toBe(true);
    });

    it("keeps the flight veil while a step advance clears the step veil", () => {
      useAnimationStore.getState().enqueueSteps([makeStep(), makeStep()], 1);
      useAnimationStore.getState().veilObjects([8]);
      useAnimationStore.getState().veilFlight(7);

      useAnimationStore.getState().advanceStep();

      const state = useAnimationStore.getState();
      expect(state.veiledObjectIds.size).toBe(0);
      expect(state.flightVeiledObjectIds.has(7)).toBe(true);
    });

    it("releases only the unveiled object", () => {
      useAnimationStore.getState().veilFlight(7);
      useAnimationStore.getState().veilFlight(9);
      useAnimationStore.getState().unveilFlight(7);

      expect([...useAnimationStore.getState().flightVeiledObjectIds]).toEqual([9]);
    });

    it("is cleared by clearQueue", () => {
      useAnimationStore.getState().veilFlight(7);
      useAnimationStore.getState().clearQueue();

      expect(useAnimationStore.getState().flightVeiledObjectIds.size).toBe(0);
    });

    it("does not touch the step veil", () => {
      useAnimationStore.getState().veilFlight(7);

      expect(useAnimationStore.getState().veiledObjectIds.size).toBe(0);
    });

    it("keeps the except-stack scope independent of the full flight veil", () => {
      useAnimationStore.getState().veilFlight(7, "except-Stack");
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Hand")).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Stack")).toBe(false);

      useAnimationStore.getState().veilFlight(7, "all");
      useAnimationStore.getState().veilFlight(9, "except-Stack");
      expect([...useAnimationStore.getState().flightVeilScopes.get(7)!].sort()).toEqual(["all", "except-Stack"]);
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Stack")).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), 9, "Stack")).toBe(false);

      useAnimationStore.getState().unveilFlight(7, "all");
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Stack")).toBe(false);
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Hand")).toBe(true);
      useAnimationStore.getState().unveilFlight(7, "except-Stack");
      expect(useAnimationStore.getState().flightVeilScopes.has(7)).toBe(false);
      expect(useAnimationStore.getState().flightVeilScopes.get(9)?.has("except-Stack")).toBe(true);
    });

    it("keeps the except-stack scope through step advances and clears it with clearQueue", () => {
      useAnimationStore.getState().enqueueSteps([makeStep(), makeStep()], 1);
      useAnimationStore.getState().veilFlight(7, "except-Stack");

      useAnimationStore.getState().advanceStep();
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Hand")).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Stack")).toBe(false);
      useAnimationStore.getState().advanceStep();
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Hand")).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), 7, "Stack")).toBe(false);

      useAnimationStore.getState().clearQueue();
      expect(useAnimationStore.getState().flightVeilScopes.has(7)).toBe(false);
    });

    it("keeps the except-stack scope on clearQueue only when flights are kept", () => {
      useAnimationStore.getState().veilFlight(7, "except-Stack");
      useAnimationStore.getState().clearQueue({ keepFlightVeils: true });
      expect(useAnimationStore.getState().flightVeilScopes.get(7)?.has("except-Stack")).toBe(true);

      useAnimationStore.getState().clearQueue();
      expect(useAnimationStore.getState().flightVeilScopes.has(7)).toBe(false);
    });
  });

  describe("advanceStep", () => {
    it("advances through steps in order", () => {
      const step1 = makeStep(100);
      const step2 = makeStep(200);
      useAnimationStore.getState().enqueueSteps([step1, step2], 1);

      expect(useAnimationStore.getState().activeStep).toEqual(expect.objectContaining(step1));
      expect(useAnimationStore.getState().isPlaying).toBe(true);

      useAnimationStore.getState().advanceStep();
      expect(useAnimationStore.getState().activeStep).toEqual(expect.objectContaining(step2));
      expect(useAnimationStore.getState().isPlaying).toBe(true);

      useAnimationStore.getState().advanceStep();
      expect(useAnimationStore.getState().activeStep).toBeNull();
      expect(useAnimationStore.getState().isPlaying).toBe(false);
    });

    it("clears when queue is empty", () => {
      useAnimationStore.getState().enqueueSteps([makeStep()], 1);
      useAnimationStore.getState().advanceStep();

      const state = useAnimationStore.getState();
      expect(state.activeStep).toBeNull();
      expect(state.isPlaying).toBe(false);
    });
  });

  describe("displayed life event order", () => {
    it("keeps three sides independent and rejects a stale shared write atomically", () => {
      const record = useAnimationStore.getState().recordDisplayedLife;
      record([0, 1], { total: 26 }, 4, 47, 1);
      record([2, 3], { total: 35 }, 4, 1, 1);
      record([4, 5], { total: 42 }, 4, 0, 1);
      const before = useAnimationStore.getState().displayedLife;
      const notify = vi.fn();
      const unsubscribe = useAnimationStore.subscribe(notify);
      record([0, 1], { total: 27 }, 4, 45, 1);
      unsubscribe();
      expect(notify).not.toHaveBeenCalled();
      expect(useAnimationStore.getState().displayedLife).toBe(before);
      expect([...useAnimationStore.getState().displayedLife!.totals]).toEqual([
        [0, { total: 26 }], [1, { total: 26 }], [2, { total: 35 }], [3, { total: 35 }], [4, { total: 42 }], [5, { total: 42 }],
      ]);
    });

    it("shows the next action's first life change after a commit landed between two beats", () => {
      const record = useAnimationStore.getState().recordDisplayedLife;
      // Action A (queued with snapshot seq 1): its first beat is shown under
      // epoch 4, then a newer snapshot commits (Show AI Hand, say), so the
      // remaining beat of A is shown under epoch 5 carrying a high position.
      record([2, 3], { total: 29 }, 4, 0, 1);
      record([2, 3], { total: 17 }, 5, 24, 1);
      // Action B (seq 2) starts counting positions from 0 in its own list. Its
      // first change must show; a position compared across lists would drop it.
      record([2, 3], { total: 16 }, 5, 0, 2);
      expect([...useAnimationStore.getState().displayedLife!.totals]).toEqual([[2, { total: 16 }], [3, { total: 16 }]]);
      record([2, 3], { total: 14 }, 5, 1, 2);
      // Within one batch the order guard still holds.
      record([2, 3], { total: 15 }, 5, 0, 2);
      expect([...useAnimationStore.getState().displayedLife!.totals]).toEqual([[2, { total: 14 }], [3, { total: 14 }]]);
      // And an earlier batch's late beat never overwrites a later batch.
      record([2, 3], { total: 17 }, 5, 30, 1);
      expect([...useAnimationStore.getState().displayedLife!.totals]).toEqual([[2, { total: 14 }], [3, { total: 14 }]]);
    });

    it("resets event order with the epoch and with clearQueue", () => {
      const record = useAnimationStore.getState().recordDisplayedLife;
      record([0, 1], { total: 6 }, 4, 47, 1);
      record([0, 1], { total: 9 }, 5, 0, 1);
      record([0, 1], { total: 7 }, 4, 49, 1);
      expect([...useAnimationStore.getState().displayedLife!.totals]).toEqual([[0, { total: 9 }], [1, { total: 9 }]]);
      useAnimationStore.getState().clearQueue();
      expect(useAnimationStore.getState().displayedLife).toBeNull();
      record([0, 1], { total: 30 }, 1, 0, 1);
      expect([...useAnimationStore.getState().displayedLife!.totals]).toEqual([[0, { total: 30 }], [1, { total: 30 }]]);
    });
  });

  describe("clearQueue", () => {
    it("resets all animation state", () => {
      useAnimationStore.getState().enqueueSteps([makeStep(), makeStep()], 1);
      expect(useAnimationStore.getState().isPlaying).toBe(true);

      useAnimationStore.getState().clearQueue();

      const state = useAnimationStore.getState();
      expect(state.queue).toHaveLength(0);
      expect(state.activeStep).toBeNull();
      expect(state.isPlaying).toBe(false);
    });
  });

  describe("captureSnapshot", () => {
    it("reads data-object-id elements from DOM", () => {
      const mockRect = {
        x: 10,
        y: 20,
        width: 100,
        height: 150,
        top: 20,
        right: 110,
        bottom: 170,
        left: 10,
        toJSON: () => ({}),
      } as DOMRect;

      const el1 = document.createElement("div");
      el1.setAttribute("data-object-id", "42");
      el1.getBoundingClientRect = vi.fn(() => mockRect);

      const el2 = document.createElement("div");
      el2.setAttribute("data-object-id", "99");
      el2.getBoundingClientRect = vi.fn(() => mockRect);

      document.body.appendChild(el1);
      document.body.appendChild(el2);

      const snapshot = useAnimationStore.getState().captureSnapshot();

      expect(snapshot.size).toBe(2);
      expect(snapshot.get(42)).toBe(mockRect);
      expect(snapshot.get(99)).toBe(mockRect);

      document.body.removeChild(el1);
      document.body.removeChild(el2);
    });

    it("returns empty map when no elements exist", () => {
      const snapshot = useAnimationStore.getState().captureSnapshot();
      expect(snapshot.size).toBe(0);
    });
  });

  describe("positionRegistry", () => {
    it("registers and retrieves positions", () => {
      const rect = { x: 5, y: 10 } as DOMRect;
      useAnimationStore.getState().registerPosition(7, rect);

      expect(useAnimationStore.getState().getPosition(7)).toBe(rect);
    });
  });
});
