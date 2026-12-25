import { act } from "react";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { audioManager } from "../../../audio/AudioManager.ts";
import { presentEffect } from "../../../animation/choreography/index.ts";
import { COMBAT_STRIKE_BANDS } from "../../../animation/combatStrike.ts";
import { createCardVfxPresenter } from "../../../animation/presenters/cardVfx.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../../animation/presenters/types.ts";
import {
  PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, usePreventionCues, type PreventionCue,
} from "../../../animation/preventionCues.ts";
import type { AnimationStep, StepEffect, VfxQuality } from "../../../animation/types.ts";
import { stepsOf } from "../../../test/preventedDamageBatches.ts";
import { PreventionShieldLayer } from "../PreventionShieldLayer.tsx";
import type * as CardSlamModule from "../CardSlamAnimation.tsx";

const slams = vi.hoisted(() => ({ impact: null as (() => void) | null }));

vi.mock("../CardSlamAnimation.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof CardSlamModule>();
  return {
    ...actual,
    applyCombatSlam: vi.fn((_element: HTMLElement, _objectId: number, _x: number, _y: number, _pace: number, _band: unknown, hit: () => void) => {
      slams.impact = hit;
      return () => {};
    }),
    applyCombatKnockback: vi.fn(() => {}),
    applyCardSlam: vi.fn((_element: HTMLElement, _targetX: number, _targetY: number, _speed: number, onImpact: () => void) => {
      slams.impact = onImpact;
      return true;
    }),
    applyCardKnockback: vi.fn(() => true),
  };
});

const PACE = 1;
const PACING = { effects: 1, combat: 0.1, banners: 1 };
const HOLD_MS = PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE;

function stepsFor(name: string): AnimationStep[] {
  return stepsOf(name, { pacingMultipliers: PACING }).flat();
}

/** The hit a step presents. */
function hitOf(step: AnimationStep): StepEffect {
  const hit = step.effects.find(({ event }) => event.type === "DamageDealt");
  if (!hit) throw new Error("expected a step with a DamageDealt hit");
  return hit;
}

function flightMsOf(hit: StepEffect): number {
  if (!hit.strikeBand) throw new Error("expected a combat strike band from the pre-event state");
  return hit.strikeBand.flightMs * PACE;
}

function startsOf(steps: readonly AnimationStep[]): number[] {
  const starts: number[] = [];
  let at = 0;
  for (const step of steps) {
    starts.push(at);
    at += step.duration;
  }
  return starts;
}

function landingsOf(steps: readonly AnimationStep[], starts: readonly number[]): number[] {
  return steps.map((step, index) => starts[index]! + flightMsOf(hitOf(step)));
}

function sourceElement(): HTMLElement {
  const element = document.createElement("div");
  Object.defineProperty(element, "offsetWidth", { value: 80 });
  element.getBoundingClientRect = () => new DOMRect(100, 200, 80, 60);
  document.body.append(element);
  return element;
}

function contextFor(
  stepEffects: readonly StepEffect[],
  source: HTMLElement,
  { vfxQuality = "full" as VfxQuality, reduceMotion = false } = {},
): ChoreographyContext {
  return {
    stepEffects,
    owningStepMs: stepEffects[0]?.duration ?? 0,
    snapshotSeq: 1,
    pace: PACE,
    vfxQuality,
    reduceMotion,
    classic: {
      damageTargetPosition: () => ({ x: 100, y: 200 }),
      cardElement: () => source,
      center: (rect: DOMRect) => ({ x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 }),
      objectPosition: () => ({ x: 40, y: 60 }),
      objectRect: () => new DOMRect(10, 20, 63, 88),
      snapshotRect: () => undefined,
      landDamageHit: () => {},
      spawnFloat: () => {},
      scheduleStepTimeout: (callback: () => void, delay: number) => {
        setTimeout(callback, delay);
      },
      particles: {
        explosion: () => {},
        playerDamage: () => {},
        healEffect: () => {},
        summonBurst: () => {},
        slamImpact: () => {},
        forgeStrike: () => {},
        forgeHeat: () => {},
        damageFlurry: () => {},
      },
    } as unknown as ClassicPresenter,
    cardVfx: createCardVfxPresenter(() => null),
  };
}

interface Sample {
  at: number;
  /** How many `[data-prevention-shield]` elements the DOM has. */
  rendered: number;
  cues: PreventionCue[];
  /** Rendered (every stored cue is) and already stamped. */
  readable: PreventionCue[];
}

interface Timeline {
  origin: number;
  landings: number[];
  samples: Sample[];
}

/** Play each step's DamageDealt hits at its start, landing them after the lead's flight, and walk time in 10 ms steps. */
function play(steps: readonly AnimationStep[], container: HTMLElement, source: HTMLElement): Timeline {
  const starts = startsOf(steps);
  const landings = landingsOf(steps, starts);
  const origin = performance.now();
  const samples: Sample[] = [];
  const end = Math.max(...landings) + PREVENTION_SHIELD_MS * 2 + 100;
  let next = 0;
  for (let at = 0; at <= end; at += 10) {
    while (next < steps.length && starts[next]! <= at) {
      const step = steps[next]!;
      const hits = step.effects.filter(({ event }) => event.type === "DamageDealt");
      if (hits.length === 0) throw new Error(`step ${next} has no DamageDealt hit`);
      slams.impact = null;
      act(() => {
        for (const hit of hits) presentEffect(hit, contextFor(step.effects, source));
      });
      const land = slams.impact;
      if (!land) throw new Error(`step ${next} registered no slam impact`);
      setTimeout(land, flightMsOf(hits[0]!));
      next += 1;
    }
    act(() => { vi.advanceTimersByTime(0); });
    const cues = usePreventionCues.getState().cues;
    const rendered = container.querySelectorAll("[data-prevention-shield]").length;
    const now = performance.now();
    samples.push({ at, rendered, cues, readable: cues.filter((cue) => cue.stampsAt <= now) });
    act(() => { vi.advanceTimersByTime(10); });
  }
  return { origin, landings, samples };
}

function cuesCreated(samples: readonly Sample[]): PreventionCue[] {
  const seen = new Map<number, PreventionCue>();
  for (const sample of samples) {
    for (const cue of sample.cues) if (!seen.has(cue.id)) seen.set(cue.id, cue);
  }
  return [...seen.values()];
}

function readableCueIds(samples: readonly Sample[]): number[] {
  const order: number[] = [];
  for (const sample of samples) {
    for (const cue of sample.readable) {
      if (order[order.length - 1] !== cue.id) order.push(cue.id);
    }
  }
  return order;
}

function readableSpan(samples: readonly Sample[], id: number): number {
  const from = samples.findIndex((sample) => sample.readable.some((cue) => cue.id === id));
  if (from < 0) throw new Error(`cue ${id} was never readable`);
  const to = samples.findIndex((sample, index) => index > from && !sample.readable.some((cue) => cue.id === id));
  if (to < 0) throw new Error(`cue ${id} never stopped being readable`);
  return samples[to]!.at - samples[from]!.at;
}

interface ReadableRun {
  cue: PreventionCue;
  from: number;
  to: number;
}

/** Each cue that was readable, in first-readable order, with the samples it was readable in. */
function readableRuns(samples: readonly Sample[]): ReadableRun[] {
  const runs = new Map<number, ReadableRun>();
  for (const sample of samples) {
    for (const cue of sample.readable) {
      const run = runs.get(cue.id);
      if (run) run.to = sample.at;
      else runs.set(cue.id, { cue, from: sample.at, to: sample.at });
    }
  }
  return [...runs.values()];
}

function shieldElements(container: HTMLElement): HTMLElement[] {
  return [...container.querySelectorAll<HTMLElement>("[data-prevention-shield]")];
}

function readableShields(container: HTMLElement): { cue: PreventionCue; element: HTMLElement }[] {
  const cues = usePreventionCues.getState().cues;
  const elements = shieldElements(container);
  if (elements.length !== cues.length) throw new Error("every stored cue is rendered");
  const now = performance.now();
  return cues.flatMap((cue, index) => cue.stampsAt <= now ? [{ cue, element: elements[index]! }] : []);
}

function sampleStore(container: HTMLElement, at: number): Sample {
  const cues = usePreventionCues.getState().cues;
  const now = performance.now();
  return {
    at,
    rendered: container.querySelectorAll("[data-prevention-shield]").length,
    cues,
    readable: cues.filter((cue) => cue.stampsAt <= now),
  };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  slams.impact = null;
  usePreventionCues.setState({ cues: [] });
  vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  usePreventionCues.getState().clear();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("prevention shield pacing", () => {
  it("shows contested_shield's 3 then 1 at the fastest combat pace without two readable shields", () => {
    const steps = stepsFor("contested_shield");
    expect(steps.map(hitOf).map(({ prevented }) => prevented)).toEqual([[3], [1]]);
    const starts = startsOf(steps);
    const landings = landingsOf(steps, starts);
    expect(landings[1]!).toBeGreaterThan(landings[0]!);
    // The second landing falls inside the first shield's 800 ms, so the test covers the overlap.
    expect(landings[1]! - landings[0]!).toBeLessThan(PREVENTION_SHIELD_MS);

    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const timeline = play(steps, container, source);
      expect(timeline.samples.every((sample) => sample.rendered === sample.cues.length)).toBe(true);
      expect(timeline.samples.every((sample) => sample.readable.length <= 1)).toBe(true);
      const cues = cuesCreated(timeline.samples);
      expect(cues.map(({ amount }) => amount)).toEqual([3, 1]);
      expect(readableCueIds(timeline.samples)).toEqual(cues.map(({ id }) => id));

      const [first, second] = cues as [PreventionCue, PreventionCue];
      // The first hit lands 510 ms before the second (870 - 360), at the 0.1 combat pace.
      expect(first.holdMs).toBe(510);
      expect(second.holdMs).toBe(HOLD_MS);
      expect(readableSpan(timeline.samples, first.id)).toBeGreaterThanOrEqual(first.holdMs);
      for (const [index, cue] of cues.entries()) {
        expect(cue.stampsAt - timeline.origin).toBeGreaterThanOrEqual(timeline.landings[index]!);
        expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(timeline.landings[index]! + 10);
      }
    } finally {
      source.remove();
    }
  });

  it("shows elves_armor's five hits in five steps once each, on their own hit, without the delay adding up", () => {
    const steps = stepsFor("elves_armor");
    expect(steps).toHaveLength(5);
    for (const step of steps) expect(hitOf(step).strikeBand).toBe(COMBAT_STRIKE_BANDS.light);

    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const timeline = play(steps, container, source);
      expect(timeline.samples.every((sample) => sample.rendered === sample.cues.length)).toBe(true);
      expect(timeline.samples.every((sample) => sample.readable.length <= 1)).toBe(true);
      const cues = cuesCreated(timeline.samples);
      expect(cues).toHaveLength(5);
      expect(cues.every(({ amount }) => amount === 1)).toBe(true);
      // Every shield is shown once, in hit order.
      expect(readableCueIds(timeline.samples)).toEqual(cues.map(({ id }) => id));
      for (const [index, cue] of cues.entries()) {
        expect(cue.stampsAt - timeline.origin).toBeGreaterThanOrEqual(timeline.landings[index]!);
        expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(timeline.landings[index]! + 10);
      }
      // The fifth waits for nothing accumulated from the four before it.
      expect(cues[4]!.stampsAt - timeline.origin - timeline.landings[4]!).toBeLessThanOrEqual(10);
    } finally {
      source.remove();
    }
  });

  it.each([
    ["crusader_armors", [1, 1, 1, 1]],
    ["knight_then_wurm", [1, 1, 4]],
  ] as [string, number[]][])(
    "stamps on its own hit when the hit before came in an earlier engine response: %s",
    (name, amounts) => {
      const steps = stepsFor(name);
      expect(steps).toHaveLength(2);
      const source = sourceElement();
      const { container } = render(<PreventionShieldLayer />);
      try {
        const timeline = play(steps, container, source);
        expect(timeline.samples.every((sample) => sample.rendered === sample.cues.length)).toBe(true);
        expect(timeline.samples.every((sample) => sample.readable.length <= 1)).toBe(true);
        const runs = readableRuns(timeline.samples);
        expect(runs.map(({ cue }) => cue.amount)).toEqual(amounts);

        const [firstLanding, secondLanding] = timeline.landings as [number, number];
        // Each response's first shield (the second response's shields start at readable index 2).
        for (const [hitIndex, runIndex] of [[0, 0], [1, 2]] as const) {
          const cue = runs[runIndex]!.cue;
          expect(cue.stampsAt - timeline.origin).toBeGreaterThanOrEqual(timeline.landings[hitIndex]!);
          expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(timeline.landings[hitIndex]! + 10);
        }
        // The first response's second shield is seen for at least 80 ms before the second landing.
        const second = runs[1]!;
        expect(second.to - second.from).toBeGreaterThanOrEqual(80);
        expect(second.cue.stampsAt - timeline.origin).toBeGreaterThanOrEqual(firstLanding);
        expect(second.to).toBeLessThanOrEqual(secondLanding);
      } finally {
        source.remove();
      }
    },
  );

  it("keeps the earlier hit's unseen shield beside the Wurm's single 4 at minimal quality, then gives it up first", () => {
    const steps = stepsFor("knight_then_wurm");
    expect(steps).toHaveLength(2);
    const [knight, wurm] = steps as [AnimationStep, AnimationStep];
    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      act(() => { presentEffect(hitOf(knight), contextFor(knight.effects, source, { vfxQuality: "minimal" })); });
      act(() => { vi.advanceTimersByTime(0); });
      expect(usePreventionCues.getState().cues.map(({ amount }) => amount)).toEqual([1, 1]);
      expect(readableShields(container).map(({ cue }) => cue.amount)).toEqual([1]);

      act(() => { vi.advanceTimersByTime(100); });
      act(() => { presentEffect(hitOf(wurm), contextFor(wurm.effects, source, { vfxQuality: "minimal" })); });
      act(() => { vi.advanceTimersByTime(0); });

      const both = readableShields(container);
      expect(both).toHaveLength(2);
      expect(both.map(({ element }) => element.textContent)).toEqual(["1", "4"]);
      const [left, right] = both as [{ cue: PreventionCue; element: HTMLElement }, { cue: PreventionCue; element: HTMLElement }];
      expect(left.cue.side).toBe("left");
      expect(right.cue.side).toBe("right");
      expect(left.cue.sideBySide).toBe(true);
      expect(right.cue.sideBySide).toBe(true);
      expect(left.cue.hit).toBe(hitOf(knight).shieldHit);
      expect(right.cue.hit).toBe(hitOf(wurm).shieldHit);
      expect(left.cue.hit).not.toBe(right.cue.hit);
      expect(parseFloat(left.element.style.top)).toBeCloseTo(parseFloat(right.element.style.top));
      expect(parseFloat(right.element.style.left) - parseFloat(left.element.style.left)).toBeCloseTo(left.cue.size);
      const leftEnds = left.cue.stampsAt + (left.cue.lastsMs ?? PREVENTION_SHIELD_MS);
      const rightEnds = right.cue.stampsAt + (right.cue.lastsMs ?? PREVENTION_SHIELD_MS);
      expect(leftEnds).toBeLessThan(rightEnds);

      act(() => { vi.advanceTimersByTime(640); });
      expect(usePreventionCues.getState().cues.map(({ amount }) => amount)).toEqual([4]);
      expect(readableShields(container).map(({ element }) => element.textContent)).toEqual(["4"]);
      act(() => { vi.advanceTimersByTime(160); });
      expect(usePreventionCues.getState().cues).toEqual([]);
      expect(shieldElements(container)).toHaveLength(0);
    } finally {
      source.remove();
    }
  });

  // The two tests below drive the store itself with plain numbers: it knows no cards, only amounts per hit.
  it("shows two shields of one creature target one after another without side-by-side room", () => {
    const target = { Object: 50 };
    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const show = (amount: number, hit: number) => usePreventionCues.getState().show({
        target, hit, holdMs: HOLD_MS, at: { x: 200, y: 200 }, underBar: false,
        amount, froms: [], size: 60, sideBySide: false, speed: 1,
      });
      const samples: Sample[] = [];
      for (let at = 0; at <= 2500; at += 10) {
        if (at === 0) act(() => { show(1, 1); show(1, 1); });
        if (at === 100) act(() => { show(4, 2); show(2, 2); });
        act(() => { vi.advanceTimersByTime(0); });
        samples.push(sampleStore(container, at));
        act(() => { vi.advanceTimersByTime(10); });
      }
      const runs = readableRuns(samples);
      expect(runs.map(({ cue }) => cue.amount)).toEqual([1, 1, 4, 2]);
      expect(runs.map(({ cue }) => cue.hit)).toEqual([1, 1, 2, 2]);
      expect(runs.map(({ cue }) => cue.id)).toEqual(runs.map(({ cue }) => cue.id).sort((a, b) => a - b));
      expect(samples.every((sample) => sample.readable.length <= 1)).toBe(true);
      expect(samples.at(-1)!.cues).toEqual([]);
    } finally {
      source.remove();
    }
  });

  it("shows three late shields in turn beside a new one, without ever showing more than two at once", () => {
    const target = { Object: 60 };
    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const show = (amount: number, hit: number) => usePreventionCues.getState().show({
        target, hit, holdMs: HOLD_MS, at: { x: 200, y: 200 }, underBar: false,
        amount, froms: [], size: 60, sideBySide: true, speed: 1,
      });
      const samples: Sample[] = [];
      for (let at = 0; at <= 1000; at += 10) {
        if (at === 0) act(() => { show(1, 1); show(2, 1); show(3, 1); show(4, 1); });
        if (at === 100) act(() => { show(7, 2); });
        act(() => { vi.advanceTimersByTime(0); });
        samples.push(sampleStore(container, at));
        act(() => { vi.advanceTimersByTime(10); });
      }
      const runs = readableRuns(samples);
      expect(runs.map(({ cue }) => cue.amount).sort((a, b) => a - b)).toEqual([1, 2, 3, 4, 7]);
      for (const { cue } of runs) {
        if (cue.amount === 7) expect(cue.side).toBe("right");
        else if (cue.amount !== 1) expect(cue.side).toBe("left");
      }
      expect(samples.every((sample) => sample.readable.length <= 2)).toBe(true);
      expect(Math.max(...samples.map((sample) => sample.readable.length))).toBe(2);
      expect(samples.at(-1)!.cues).toEqual([]);
    } finally {
      source.remove();
    }
  });

  it("leaves a hit's own waiting shield its time when more of that hit starts", () => {
    const responses = stepsOf("crusader_armors", { pacingMultipliers: PACING });
    const step = responses[0]![0]!;
    const source = sourceElement();
    try {
      act(() => { presentEffect(hitOf(step), contextFor(step.effects, source, { vfxQuality: "minimal" })); });
      const before = usePreventionCues.getState().cues;
      expect(before).toHaveLength(2);
      usePreventionCues.getState().hurry({ Player: 1 }, 200, hitOf(step).shieldHit);
      expect(usePreventionCues.getState().cues).toBe(before);
      usePreventionCues.getState().hurry({ Player: 1 }, 200);
      expect(usePreventionCues.getState().cues.map(({ stampsAt }) => stampsAt - performance.now())).toEqual([0, 100]);
    } finally {
      source.remove();
    }
  });

  it("shows fog_two_targets' shields on their own landings, the player's second after the first has gone", () => {
    const steps = stepsFor("fog_two_targets");
    expect(steps).toHaveLength(3);
    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const timeline = play(steps, container, source);
      expect(timeline.samples.every((sample) => sample.rendered === sample.cues.length)).toBe(true);
      const cues = cuesCreated(timeline.samples);
      expect(cues.map(({ amount }) => amount)).toEqual([3, 2, 2, 1]);
      expect(cues.every(({ waitMs }) => waitMs === 0)).toBe(true);
      const [player, bears, mammoth, latePlayer] = cues as [PreventionCue, PreventionCue, PreventionCue, PreventionCue];
      const [firstLanding, exchangeLanding, lateLanding] = timeline.landings as [number, number, number];
      const sampleAt = (at: number) => timeline.samples.find((sample) => sample.at === at)!;

      expect(sampleAt(exchangeLanding + 10).readable.map(({ id }) => id))
        .toEqual([player.id, bears.id, mammoth.id]);
      const playerEnds = firstLanding + PREVENTION_SHIELD_MS;
      expect(sampleAt(playerEnds - 10).readable.map(({ id }) => id)).toContain(player.id);
      expect(sampleAt(playerEnds).readable.map(({ id }) => id)).toEqual([bears.id, mammoth.id]);
      expect(sampleAt(lateLanding + 10).readable.map(({ id }) => id))
        .toEqual([bears.id, mammoth.id, latePlayer.id]);
      const creaturesEnd = exchangeLanding + PREVENTION_SHIELD_MS;
      expect(sampleAt(creaturesEnd - 10).readable.map(({ id }) => id)).toEqual([bears.id, mammoth.id, latePlayer.id]);
      expect(sampleAt(creaturesEnd).readable.map(({ id }) => id)).toEqual([latePlayer.id]);
      const allEnd = lateLanding + PREVENTION_SHIELD_MS;
      expect(sampleAt(allEnd - 10).readable.map(({ id }) => id)).toEqual([latePlayer.id]);
      expect(sampleAt(allEnd).readable).toEqual([]);
    } finally {
      source.remove();
    }
  });

  it("lets bears_armors' pairs take the time until the next hit, either side of the 0.1 pace", () => {
    const steps = stepsFor("bears_armors");
    expect(steps).toHaveLength(3);
    for (const step of steps) expect(hitOf(step).prevented).toEqual([1, 1]);

    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const timeline = play(steps, container, source);
      expect(timeline.samples.every((sample) => sample.rendered === sample.cues.length)).toBe(true);
      expect(timeline.samples.every((sample) => sample.readable.length <= 1)).toBe(true);
      const cues = cuesCreated(timeline.samples);
      expect(cues).toHaveLength(6);
      expect(cues.every(({ amount }) => amount === 1)).toBe(true);
      expect(readableCueIds(timeline.samples)).toEqual(cues.map(({ id }) => id));

      const [a1, a2, b1, b2, c1, c2] = cues as [PreventionCue, PreventionCue, PreventionCue, PreventionCue, PreventionCue, PreventionCue];
      const [firstLanding, secondLanding, thirdLanding] = timeline.landings as [number, number, number];
      // A pair shares the 510 ms until the next hit: 255 ms each.
      expect([a1, a2, b1, b2].map(({ holdMs }) => holdMs)).toEqual([255, 255, 255, 255]);
      expect(a2.stampsAt - a1.stampsAt).toBe(255);
      expect(b2.stampsAt - b1.stampsAt).toBe(255);
      for (const cue of [a1, a2]) expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(secondLanding);
      for (const cue of [b1, b2]) expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(thirdLanding);
      for (const [cue, landing] of [[a1, firstLanding], [b1, secondLanding], [c1, thirdLanding]] as const) {
        expect(cue.stampsAt - timeline.origin).toBeGreaterThanOrEqual(landing);
        expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(landing + 10);
      }
      // The last pair gets its normal time.
      expect([c1, c2].map(({ holdMs }) => holdMs)).toEqual([HOLD_MS, HOLD_MS]);
      expect(c2.stampsAt - c1.stampsAt).toBe(HOLD_MS);
    } finally {
      source.remove();
    }
  });
});
