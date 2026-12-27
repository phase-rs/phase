import { act } from "react";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { audioManager } from "../../../audio/AudioManager.ts";
import { presentEffect } from "../../../animation/choreography/index.ts";
import { COMBAT_STRIKE_BANDS } from "../../../animation/combatStrike.ts";
import { createCardVfxPresenter } from "../../../animation/presenters/cardVfx.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../../animation/presenters/types.ts";
import {
  PREVENTION_MIN_TURN_MS, PREVENTION_READ_MS, PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, usePreventionCues, type PreventionCue,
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
  /** Cues whose rendered amount is no longer hidden by the shield's visibility gate. */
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
    samples.push(sampleStore(container, at));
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

/** Every amount stands long enough to read, never more than two at once, and of two the earlier hit's is on the left and gone first. */
function expectEachReadable(samples: readonly Sample[], minMs = PREVENTION_READ_MS): void {
  for (const { from, to } of readableRuns(samples)) expect(to + 10 - from).toBeGreaterThanOrEqual(minMs);
  for (const { readable } of samples) {
    expect(readable.length).toBeLessThanOrEqual(2);
    if (readable.length < 2) continue;
    expect(readable.map(({ side }) => side)).toEqual(["left", "right"]);
    const [left, right] = readable as [PreventionCue, PreventionCue];
    expect(samples.findLast(({ cues }) => cues.some(({ id }) => id === left.id))!.at)
      .toBeLessThan(samples.findLast(({ cues }) => cues.some(({ id }) => id === right.id))!.at);
  }
}

function shieldElements(container: HTMLElement): HTMLElement[] {
  return [...container.querySelectorAll<HTMLElement>("[data-prevention-shield]")];
}

function readableShields(
  container: HTMLElement,
  cues = usePreventionCues.getState().cues,
  elements = shieldElements(container),
): { cue: PreventionCue; element: HTMLElement }[] {
  if (elements.length !== cues.length) throw new Error("every stored cue is rendered");
  return cues.flatMap((cue, index) => {
    const element = elements[index]!;
    const label = element.querySelector("span");
    if (element.style.visibility !== "visible" || label?.textContent !== String(cue.amount)) return [];
    // Fake timers drive the visibility gate, not Framer Motion's opacity animation.
    const { display, visibility } = getComputedStyle(label);
    return display !== "none" && visibility !== "hidden" && visibility !== "collapse" ? [{ cue, element }] : [];
  });
}

function sampleStore(container: HTMLElement, at: number): Sample {
  const cues = usePreventionCues.getState().cues;
  const elements = shieldElements(container);
  return {
    at,
    rendered: elements.length,
    cues,
    readable: readableShields(container, cues, elements).map(({ cue }) => cue),
  };
}

function expectTurns(samples: readonly Sample[], amounts: number[], side: PreventionCue["side"], speed = 1): void {
  const turns: { cue: PreventionCue; samples: number }[] = [];
  let previous: PreventionCue | undefined;
  for (const { readable } of samples) {
    const current = readable.filter((cue) => cue.side === side);
    expect(current.length).toBeLessThanOrEqual(1);
    const cue = current[0];
    if (cue) {
      if (cue.id !== previous?.id) turns.push({ cue, samples: 0 });
      turns.at(-1)!.samples++;
      if (previous?.turnEndsAt !== undefined && previous.id === cue.id) {
        expect(cue.turnEndsAt).toBe(previous.turnEndsAt);
      }
    }
    previous = cue;
  }
  expect(turns.map(({ cue }) => cue.amount)).toEqual(amounts);
  for (const turn of turns) {
    expect(turn.samples * 10).toBeGreaterThanOrEqual(PREVENTION_MIN_TURN_MS * speed);
  }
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
        expectEachReadable(timeline.samples);
        const runs = readableRuns(timeline.samples);
        expect(runs.map(({ cue }) => cue.amount).sort()).toEqual(amounts);

        const hits = [...new Set(runs.map(({ cue }) => cue.hit))];
        expect(hits).toHaveLength(2);
        // Each hit's first shield stamps as that hit lands.
        for (const [index, hit] of hits.entries()) {
          const first = Math.min(...runs.filter(({ cue }) => cue.hit === hit).map(({ from }) => from));
          expect(first).toBeGreaterThanOrEqual(timeline.landings[index]!);
          expect(first).toBeLessThanOrEqual(timeline.landings[index]! + 10);
        }
        expect(timeline.samples.at(-1)!.cues).toEqual([]);
      } finally {
        source.remove();
      }
    },
  );

  it("shows both of the Knight's 1s beside the Wurm's 4 at minimal quality, each to be read, and gone first", () => {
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

      // The first 1 has been up for 100 ms: it moves to the left, and the other 1 follows it there.
      const both = () => readableShields(container).map(({ cue, element }) => [cue.side, element.textContent, cue.hit]);
      const [first, second] = [hitOf(knight).shieldHit, hitOf(wurm).shieldHit];
      expect(first).not.toBe(second);
      expect(both()).toEqual([["left", "1", first], ["right", "4", second]]);
      const [left, right] = shieldElements(container).filter((element) => element.style.visibility === "visible");
      expect(left!.style.top).toBe(right!.style.top);
      const samples: Sample[] = [];
      for (let at = 0; at <= 1500; at += 10) {
        samples.push(sampleStore(container, at));
        if (at === PREVENTION_READ_MS) expect(both()).toEqual([["left", "1", first], ["right", "4", second]]);
        act(() => { vi.advanceTimersByTime(10); });
      }
      expectEachReadable(samples);
      expect(readableRuns(samples).map(({ cue }) => cue.amount)).toEqual([1, 4, 1]);
      expect(shieldElements(container)).toHaveLength(0);
    } finally {
      source.remove();
    }
  });

  // Below, the store alone, with plain numbers: it knows no cards, only amounts per hit.
  it.each([
    ["side by side where two fit", true, [1, 7, 2, 3, 4]],
    ["one after another on the smallest card", false, [1, 2, 3, 4, 7]],
  ] as [string, boolean, number[]][])("gives each amount its time when the next hit lands at once: %s", (_name, sideBySide, order) => {
    const { container } = render(<PreventionShieldLayer />);
    const show = (amount: number, hit: number) => usePreventionCues.getState().show({
      target: { Object: 60 }, hit, holdMs: HOLD_MS, at: { x: 200, y: 200 }, underBar: false,
      amount, froms: [], size: 40, sideBySide, speed: 1,
    });
    const samples: Sample[] = [];
    for (let at = 0; at <= 2500; at += 10) {
      if (at === 0) act(() => { show(1, 1); show(2, 1); show(3, 1); show(4, 1); });
      if (at === 30) act(() => { show(7, 2); });
      act(() => { vi.advanceTimersByTime(0); });
      samples.push(sampleStore(container, at));
      act(() => { vi.advanceTimersByTime(10); });
    }
    // A 187.5 ms turn can occupy only 18 of the 10 ms samples.
    expectEachReadable(samples, 180);
    const runs = readableRuns(samples);
    expect(runs.map(({ cue }) => cue.amount)).toEqual(order);
    for (const { cue } of runs.filter(({ cue }) => cue.amount >= 2 && cue.amount <= 4)) {
      expect(cue.lastsMs).toBe(187.5 / PREVENTION_SHIELD_FADE);
    }
    expect(Math.max(...samples.map(({ readable }) => readable.length))).toBe(sideBySide ? 2 : 1);
    expect(samples.at(-1)!.cues).toEqual([]);
  });

  it("shows five quick hits in order on the smallest card without a long wait for the fifth", () => {
    const { container } = render(<PreventionShieldLayer />);
    const apart = 40;
    const fifthHit = 4 * apart;
    const origin = performance.now();
    const samples: Sample[] = [];
    for (let at = 0; at <= 2500; at += 10) {
      if (at <= fifthHit && at % apart === 0) {
        const amount = at / apart + 1;
        act(() => usePreventionCues.getState().show({
          target: { Object: 60 }, hit: amount, holdMs: HOLD_MS, at: { x: 200, y: 200 }, underBar: false,
          amount, froms: [], size: 40, sideBySide: false, speed: 1,
        }));
      }
      act(() => { vi.advanceTimersByTime(0); });
      samples.push(sampleStore(container, at));
      act(() => { vi.advanceTimersByTime(10); });
    }
    const runs = readableRuns(samples);
    expect(runs.map(({ cue }) => cue.amount)).toEqual([1, 2, 3, 4, 5]);
    expect(samples.every(({ readable }) => readable.length <= 1)).toBe(true);
    expectEachReadable(samples, PREVENTION_MIN_TURN_MS);
    const fifthWait = runs[4]!.cue.stampsAt - origin - fifthHit;
    expect(fifthWait).toBeLessThanOrEqual(750);
    expect(samples.at(-1)!.cues).toEqual([]);
  });

  it.each([true, false])("loses no amount of three hits that land at once (side by side: %s)", (sideBySide) => {
    const { container } = render(<PreventionShieldLayer />);
    const show = (amount: number, hit: number) => usePreventionCues.getState().show({
      target: { Player: 1 }, hit, holdMs: PREVENTION_READ_MS, at: { x: 200, y: 200 }, underBar: true,
      amount, froms: [], size: 76, sideBySide, speed: 1,
    });
    const samples: Sample[] = [];
    for (let at = 0; at <= 3000; at += 10) {
      if (at === 0) act(() => { show(1, 1); show(2, 1); });
      if (at === 100) act(() => { show(3, 2); show(4, 2); });
      if (at === 150) act(() => { show(5, 3); });
      act(() => { vi.advanceTimersByTime(0); });
      samples.push(sampleStore(container, at));
      act(() => { vi.advanceTimersByTime(10); });
    }
    for (const { readable } of samples) {
      expect(readable.length).toBeLessThanOrEqual(sideBySide ? 2 : 1);
    }
    expectTurns(samples, sideBySide ? [1, 2, 3, 4] : [1, 2, 3, 4, 5], sideBySide ? "left" : undefined);
    expect(samples.findLast(({ readable }) => readable.length > 0)?.readable.map(({ amount }) => amount)).toEqual([5]);
    expect(samples.at(-1)!.cues).toEqual([]);
  });

  it.each([
    { times: [0, 40, 80, 120, 160, 200], streak: false, speed: 1, sideBySide: true },
    { times: [0, 40, 80, 120, 160, 200], streak: true, speed: 1, sideBySide: true },
    { times: [0, 40, 80, 120, 160, 380], streak: false, speed: 1, sideBySide: true },
    { times: [0, 100, 200, 300], streak: false, speed: 1, sideBySide: true },
    { times: [0, 100, 200, 300], streak: true, speed: 1, sideBySide: true },
    { times: [0, 40, 80, 120, 160, 200], streak: true, speed: 2, sideBySide: true },
    { times: [0, 20, 40, 60, 80, 100, 120, 140, 160, 180], streak: false, speed: 1, sideBySide: false },
  ])("keeps hits at $times in order (streak $streak, speed $speed, side by side $sideBySide)", ({
    times, streak, speed, sideBySide,
  }) => {
    const { container } = render(<PreventionShieldLayer />);
    const count = times.length;
    const samples: Sample[] = [];
    for (let at = 0; at <= 3000 * speed; at += 10) {
      const amount = times.indexOf(at / speed) + 1;
      if (amount > 0) {
        act(() => usePreventionCues.getState().show({
          target: { Object: 60 }, hit: amount, holdMs: HOLD_MS * speed, at: { x: 200, y: 200 }, underBar: false,
          amount, froms: streak ? [{ x: 0, y: 0 }] : [], size: 40, sideBySide, speed,
        }));
      }
      act(() => { vi.advanceTimersByTime(0); });
      samples.push(sampleStore(container, at));
      act(() => { vi.advanceTimersByTime(10); });
    }
    const amounts = Array.from({ length: count }, (_, index) => index + 1);
    expectTurns(samples, sideBySide ? amounts.slice(0, -1) : amounts, sideBySide ? "left" : undefined, speed);
    const first = samples.findIndex(({ readable }) => readable.length > 0);
    const last = samples.indexOf(samples.findLast(({ readable }) => readable.length > 0)!);
    for (const { readable } of samples.slice(first, last + 1)) {
      expect(readable.length).toBeGreaterThan(0);
      expect(readable.length).toBeLessThanOrEqual(sideBySide ? 2 : 1);
    }
    if (sideBySide) {
      const finalPreview = samples.findIndex(({ readable }) => readable.some(({ amount }) => amount === count));
      expect(finalPreview).toBeGreaterThanOrEqual(first);
      for (const { readable } of samples.slice(finalPreview, last + 1)) {
        expect(readable.find(({ amount }) => amount === count)?.side).toBe("right");
      }
      expect(samples[last]!.readable.map(({ amount }) => amount)).toEqual([count]);
    } else {
      const floor = readableRuns(samples).find(({ cue }) => cue.amount === 2)!.cue;
      expect(floor.turnEndsAt! - floor.stampsAt).toBe(PREVENTION_MIN_TURN_MS);
    }
    expect(samples.at(-1)!.cues).toEqual([]);
  });

  it("lets a fading left shield reach the next stamp when a late streak pushes the queue back", () => {
    const { container } = render(<PreventionShieldLayer />);
    const show = (amount: number, froms: PreventionCue["froms"] = []) => act(() => usePreventionCues.getState().show({
      target: { Player: 1 }, hit: amount, holdMs: HOLD_MS, at: { x: 200, y: 200 }, underBar: true,
      amount, froms, size: 76, sideBySide: true, speed: 1,
    }));
    for (const amount of [1, 2, 3, 4, 5]) {
      show(amount);
      act(() => { vi.advanceTimersByTime(40); });
    }
    act(() => { vi.advanceTimersByTime(260); });
    const before = sampleStore(container, 460).readable.find(({ side }) => side === "left")!;
    expect(before.amount).toBe(2);
    show(6, [{ x: 0, y: 0 }]);
    const after = sampleStore(container, 460).readable.find(({ side }) => side === "left")!;
    expect([after.id, after.turnEndsAt]).toEqual([before.id, before.turnEndsAt]);
    act(() => { vi.advanceTimersByTime(179); });
    expect(readableShields(container).find(({ cue }) => cue.side === "left")?.cue.id).toBe(before.id);
    act(() => { vi.advanceTimersByTime(1); });
    expect(readableShields(container).find(({ cue }) => cue.side === "left")?.cue.amount).toBe(3);
  });

  it("gives a shield whose streak still flies the left turn at its own landing", () => {
    const { container } = render(<PreventionShieldLayer />);
    const streak = [{ x: 0, y: 0 }];
    const show = (amount: number, froms: PreventionCue["froms"] = []) => act(() => usePreventionCues.getState().show({
      target: { Player: 1 }, hit: amount, holdMs: HOLD_MS, at: { x: 200, y: 200 }, underBar: true,
      amount, froms, size: 76, sideBySide: true, speed: 1,
    }));
    const left = () => readableShields(container).find(({ cue }) => cue.side === "left")?.cue;
    for (const amount of [1, 2, 3, 4, 5]) {
      show(amount);
      act(() => { vi.advanceTimersByTime(40); });
    }
    act(() => { vi.advanceTimersByTime(640); });
    show(6, streak);
    const sixth = usePreventionCues.getState().cues.find(({ amount }) => amount === 6)!;
    act(() => { vi.advanceTimersByTime(60); });
    show(7, streak);
    act(() => { vi.advanceTimersByTime(119); });
    expect(left()?.amount).toBe(4);
    act(() => { vi.advanceTimersByTime(1); });
    expect(left()).toMatchObject({ id: sixth.id, amount: 6, froms: streak });
  });

  it.each([100, 130, 180, 240])("gives each of three hits with streaks its time, %i ms apart", (apart) => {
    const { container } = render(<PreventionShieldLayer />);
    const samples: Sample[] = [];
    for (let at = 0; at <= 3000; at += 10) {
      if (at <= 2 * apart && at % apart === 0) act(() => usePreventionCues.getState().show({
        target: { Player: 1 }, hit: at / apart, holdMs: HOLD_MS, at: { x: 200, y: 200 }, underBar: true,
        amount: at / apart + 1, froms: [{ x: 0, y: 0 }], size: 76, sideBySide: true, speed: 1,
      }));
      act(() => { vi.advanceTimersByTime(0); });
      samples.push(sampleStore(container, at));
      act(() => { vi.advanceTimersByTime(10); });
    }
    for (const wanted of [1, 2, 3]) {
      let run = 0;
      let longest = 0;
      for (const { readable } of samples) {
        run = readable.some(({ amount }) => amount === wanted) ? run + 10 : 0;
        longest = Math.max(longest, run);
      }
      expect(longest).toBeGreaterThanOrEqual(PREVENTION_READ_MS);
    }
    expect(samples.every(({ readable }) => readable.length <= 2)).toBe(true);
    expect(samples.at(-1)!.cues).toEqual([]);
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
