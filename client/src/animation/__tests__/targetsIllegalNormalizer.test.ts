import { describe, expect, it } from "vitest";

import type { GameEvent } from "../../adapter/types";
import { normalizeEvents } from "../eventNormalizer";
import { compileBeat } from "../compileStepsToBeats";
import type { AnimationStep } from "../types";

const BOLT = 70;
const KAVU = 80;
const OTHER = 90;

function exit(objectId: number, from: "Stack" = "Stack", to: "Graveyard" = "Graveyard"): GameEvent {
  return { type: "ZoneChanged", data: { object_id: objectId, from, to } };
}

type Outcome = "AllTargetsIllegal" | "Resolved" | "InterveningIfFalse" | "NoLegalTarget" | "Countered";

function report(objectId: number, outcome?: Outcome): GameEvent {
  const resolved = arguments.length < 2 ? "AllTargetsIllegal" : outcome;
  const data = resolved === undefined ? { object_id: objectId } : { object_id: objectId, outcome: resolved };
  return { type: "StackResolved", data };
}

function withoutReports(steps: AnimationStep[]): AnimationStep[] {
  return steps.map((step) => ({
    ...step,
    effects: step.effects.filter((effect) => effect.event.type !== "StackResolved"),
  }));
}

function stepContaining(steps: AnimationStep[], event: GameEvent): AnimationStep {
  const step = steps.find((candidate) => candidate.effects.some((effect) => effect.event === event));
  if (!step) throw new Error("exit step not found");
  return step;
}

describe("all-targets-illegal reports in the normalizer", () => {
  it("puts a fizzled spell's report first in its exit's step without changing durations or other effects", () => {
    const spellExit = exit(BOLT);
    const fizzle = report(BOLT);
    const events = [spellExit, fizzle];

    const steps = normalizeEvents(events, { pacingMultipliers: { effects: 0.5, combat: 1, banners: 1 } });
    const baseline = normalizeEvents([spellExit], { pacingMultipliers: { effects: 0.5, combat: 1, banners: 1 } });

    expect(steps).toHaveLength(baseline.length);
    expect(steps.map((step) => step.duration)).toEqual(baseline.map((step) => step.duration));
    const step = stepContaining(steps, spellExit);
    expect(step.effects[0]).toEqual({
      event: fizzle,
      duration: 0,
      displayOnly: true,
      targetsIllegalPacing: 0.5,
    });
    expect(step.effects[0].boardFlightPacing).toBeUndefined();
    expect(step.effects.slice(1)).toEqual(stepContaining(baseline, spellExit).effects);
    expect(withoutReports(steps)).toEqual(baseline);
  });

  it("gives an ability with no exit a zero-duration step, shared by neighbouring reports", () => {
    const first = report(KAVU);
    const second = report(OTHER);

    const steps = normalizeEvents([first, second]);

    expect(steps).toEqual([{
      effects: [
        { event: first, duration: 0, displayOnly: true, targetsIllegalPacing: 1 },
        { event: second, duration: 0, displayOnly: true, targetsIllegalPacing: 1 },
      ],
      duration: 0,
    }]);
  });

  it("keeps several failures in order and pairs each exit once when the same object fails twice", () => {
    const firstExit = exit(BOLT);
    const firstReport = report(BOLT);
    const between: GameEvent = { type: "TokenCreated", data: { object_id: 99, name: "Squirrel", source_id: 1 } };
    const secondExit = exit(BOLT);
    const secondReport = report(BOLT);
    const events = [firstExit, firstReport, between, secondExit, secondReport];

    const steps = normalizeEvents(events);
    const baseline = normalizeEvents([firstExit, between, secondExit]);

    expect(steps.map((step) => step.duration)).toEqual(baseline.map((step) => step.duration));
    const firstStep = stepContaining(steps, firstExit);
    const secondStep = stepContaining(steps, secondExit);
    expect(firstStep).not.toBe(secondStep);
    expect(firstStep.effects[0].event).toBe(firstReport);
    expect(secondStep.effects[0].event).toBe(secondReport);
    expect(firstStep.effects.filter((effect) => effect.event === secondReport)).toEqual([]);
    expect(secondStep.effects.filter((effect) => effect.event === firstReport)).toEqual([]);
    expect(withoutReports(steps)).toEqual(baseline);
  });

  it("keeps a destroyed permanent's move grouped with its destruction when another object's report sits between", () => {
    const move: GameEvent = {
      type: "ZoneChanged",
      data: { object_id: 101, from: "Battlefield", to: "Graveyard" },
    };
    const reportBetween = report(KAVU);
    const destroyed: GameEvent = {
      type: "CreatureDestroyed",
      data: { object_id: 101, source_id: null },
    };

    const baseline = normalizeEvents([move, destroyed]);
    const steps = normalizeEvents([move, reportBetween, destroyed]);
    const bearsSteps = steps.filter((step) => step.effects.some(
      ({ event }) => event === move || event === destroyed,
    ));

    expect(bearsSteps).toEqual(baseline);
  });

  it("adds no step for an ability's report that other steps follow", () => {
    const abilityReport = report(KAVU);
    const before: GameEvent = { type: "TokenCreated", data: { object_id: 98, name: "Squirrel", source_id: 1 } };
    const after: GameEvent = { type: "TokenCreated", data: { object_id: 99, name: "Squirrel", source_id: 2 } };
    const spellExit = exit(BOLT);

    for (const [events, host] of [
      [[abilityReport, spellExit], spellExit],
      [[before, abilityReport, after], after],
    ] as const) {
      const steps = normalizeEvents([...events]);
      const baseline = normalizeEvents(events.filter((event) => event !== abilityReport));
      expect(steps.map((step) => step.duration)).toEqual(baseline.map((step) => step.duration));
      expect(stepContaining(steps, abilityReport)).toBe(stepContaining(steps, host));
      expect(withoutReports(steps)).toEqual(baseline);
    }
  });

  it("pairs a report with the nearest earlier unclaimed exit, else the nearest later one", () => {
    const earlyReport = report(BOLT);
    const earlyExit = exit(BOLT);
    const between: GameEvent = { type: "TokenCreated", data: { object_id: 99, name: "Squirrel", source_id: 1 } };
    const lateExit = exit(BOLT);
    const lateReport = report(BOLT);

    const steps = normalizeEvents([earlyReport, earlyExit, between, lateExit, lateReport]);
    const earlyStep = stepContaining(steps, earlyExit);
    const lateStep = stepContaining(steps, lateExit);
    expect(earlyStep).not.toBe(lateStep);
    expect(earlyStep.effects[0].event).toBe(earlyReport);
    expect(lateStep.effects[0].event).toBe(lateReport);
    expect(earlyStep.effects.filter((effect) => effect.event === lateReport)).toEqual([]);
    expect(lateStep.effects.filter((effect) => effect.event === earlyReport)).toEqual([]);
  });

  it.each(["Resolved", "InterveningIfFalse", "NoLegalTarget", "Countered", undefined] as const)(
    "leaves outcome %s exactly as today's steps",
    (outcome) => {
      const spellExit = exit(BOLT);
      const events = [spellExit, report(BOLT, outcome)];
      expect(normalizeEvents(events)).toEqual(normalizeEvents([spellExit]));
      expect(normalizeEvents([report(KAVU, outcome)])).toEqual([]);
    },
  );

  it("plays no sound for a report", () => {
    const spellExit = exit(BOLT);
    const fizzle = report(BOLT);
    const steps = normalizeEvents([spellExit, fizzle]);
    const step = stepContaining(steps, spellExit);
    expect(compileBeat(step).sfx.some((effect) => effect.event === fizzle)).toBe(false);
  });
});
