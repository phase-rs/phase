import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { act } from "react";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CombatState, GameEvent, GameState, TargetRef } from "../../../adapter/types.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { presentEffect } from "../../../animation/choreography/index.ts";
import { COMBAT_STRIKE_BANDS } from "../../../animation/combatStrike.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { createCardVfxPresenter } from "../../../animation/presenters/cardVfx.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../../animation/presenters/types.ts";
import {
  PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, usePreventionCues, type PreventionCue,
} from "../../../animation/preventionCues.ts";
import type { AnimationStep, StepEffect } from "../../../animation/types.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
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

type PreventedEvent = Extract<GameEvent, { type: "DamagePrevented" }>;

interface Response {
  combat: CombatState | null;
  events: GameEvent[];
}

interface Batch {
  viewer: number;
  cards: Record<string, string>;
  responses: Response[];
}

const fixtureDir = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "../../../../../fixtures/adapter-contract",
);
const batches = JSON.parse(
  readFileSync(resolve(fixtureDir, "prevented_damage_batches.json"), "utf8"),
) as Record<string, Batch>;

const PACE = 1;
const PACING = { effects: 1, combat: 0.1, banners: 1 };

/** Printed power and toughness of the fixture's creatures. */
const printed: Record<string, [number, number]> = {
  "Grizzly Bears": [2, 2],
  "Hill Giant": [3, 3],
};

function stateFor(cards: Record<string, string>, combat: CombatState | null): GameState {
  const objects = Object.entries(cards).map(([id, name]) => {
    const stats = printed[name];
    if (!stats) return buildGameObject({ id: Number(id), name });
    const [power, toughness] = stats;
    return buildGameObject({
      id: Number(id),
      name,
      power,
      toughness,
      base_power: power,
      base_toughness: toughness,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    });
  });
  return buildGameState({ objects: buildObjectMap(...objects), combat });
}

function contestedSteps(): AnimationStep[] {
  const batch = batches.contested_shield!;
  return batch.responses.flatMap((response) => normalizeEvents(response.events, {
    preEventState: stateFor(batch.cards, response.combat),
    pacingMultipliers: PACING,
  }));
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

function contextFor(stepEffects: readonly StepEffect[], source: HTMLElement): ChoreographyContext {
  return {
    stepEffects,
    owningStepMs: stepEffects[0]?.duration ?? 0,
    snapshotSeq: 1,
    pace: PACE,
    vfxQuality: "full",
    reduceMotion: false,
    classic: {
      damageTargetPosition: () => ({ x: 100, y: 200 }),
      cardElement: () => source,
      center: (rect: DOMRect) => ({ x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 }),
      objectPosition: () => ({ x: 40, y: 60 }),
      objectRect: () => new DOMRect(10, 20, 63, 88),
      snapshotRect: () => undefined,
      landDamageHit: () => {},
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

/** Play each step's hit at its start, landing it after its own flight, and walk time in 10 ms steps. */
function play(steps: readonly AnimationStep[], container: HTMLElement, source: HTMLElement): Timeline {
  const starts = startsOf(steps);
  const landings = landingsOf(steps, starts);
  const origin = performance.now();
  const samples: Sample[] = [];
  const end = Math.max(...landings) + PREVENTION_SHIELD_MS + 100;
  let next = 0;
  for (let at = 0; at <= end; at += 10) {
    while (next < steps.length && starts[next]! <= at) {
      const step = steps[next]!;
      const hit = hitOf(step);
      slams.impact = null;
      act(() => { presentEffect(hit, contextFor(step.effects, source)); });
      const land = slams.impact;
      if (!land) throw new Error(`step ${next} registered no slam impact`);
      setTimeout(land, flightMsOf(hit));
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

function stateWithAttackers(attackers: readonly { source: number; power: number }[]): GameState {
  const objects = attackers.map(({ source, power }) => buildGameObject({
    id: source,
    name: "Attacker",
    power,
    toughness: power,
    base_power: power,
    base_toughness: power,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
  }));
  const combat = {
    attackers: attackers.map(({ source }) => ({
      object_id: source,
      defending_player: 1,
      attack_target: { type: "Player", data: 1 },
    })),
    blocker_to_attacker: {},
  } as unknown as CombatState;
  return buildGameState({ objects: buildObjectMap(...objects), combat });
}

function shieldReport(target: TargetRef, source: number, amount: number, ended: number, armor = 0): PreventedEvent {
  return {
    type: "DamagePrevented",
    data: {
      source_id: armor,
      target,
      amount,
      hits: [{ source_id: source, amount, kind: "Combat", ended }],
      is_combat: true,
    },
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
    const steps = contestedSteps();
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
      expect(second.holdMs).toBe(PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE);
      expect(readableSpan(timeline.samples, first.id)).toBeGreaterThanOrEqual(first.holdMs);
      for (const [index, cue] of cues.entries()) {
        expect(cue.stampsAt - timeline.origin).toBeGreaterThanOrEqual(timeline.landings[index]!);
        expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(timeline.landings[index]! + 10);
      }
    } finally {
      source.remove();
    }
  });

  it("shows five hits in five steps once each, on their own hit, without the delay adding up", () => {
    const specs = [31, 32, 33, 34, 35].map((source) => ({ source, power: 1 }));
    const preEventState = stateWithAttackers(specs);
    const steps = normalizeEvents(
      specs.map(({ source }) => shieldReport({ Player: 1 }, source, 1, 1)),
      { preEventState, pacingMultipliers: PACING },
    );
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

  it("stamps on its own hit when the hit before came in an earlier engine response", () => {
    const specs = [61, 62, 63, 64].map((source) => ({ source, power: 1 }));
    // One response each, as first strike, then regular damage, then triggers report theirs.
    const responses = specs.map(({ source }, index) => normalizeEvents([
      shieldReport({ Player: 1 }, source, index + 1, 1),
      // The third hit has a second shield: asked for its full time, it would still wait when the fourth lands.
      ...(index === 2 ? [shieldReport({ Player: 1 }, source, 9, 1, 100)] : []),
    ], { preEventState: stateWithAttackers(specs), pacingMultipliers: PACING }));
    const steps = responses.flat();
    expect(steps).toHaveLength(4);

    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const timeline = play(steps, container, source);
      const gaps = timeline.landings.slice(1).map((landing, index) => landing - timeline.landings[index]!);
      // Nothing in a response tells its last shield about the next hit, so each asks for its full time.
      for (const gap of gaps) expect(gap).toBeLessThan(PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE);
      expect(timeline.samples.every((sample) => sample.readable.length <= 1)).toBe(true);
      const readable = readableCueIds(timeline.samples).map((id) => cuesCreated(timeline.samples).find((cue) => cue.id === id)!);
      // Every amount is seen, the third hit's second one before the fourth lands.
      expect(readable.map(({ amount }) => amount)).toEqual([1, 2, 3, 9, 4]);
      const second = readable[3]!;
      expect(readableSpan(timeline.samples, readable[2]!.id)).toBeGreaterThanOrEqual(100);
      expect(readableSpan(timeline.samples, second.id)).toBeGreaterThanOrEqual(100);
      for (const [index, cue] of readable.filter((cue) => cue !== second).entries()) {
        expect(cue.stampsAt - timeline.origin).toBeGreaterThanOrEqual(timeline.landings[index]!);
        expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(timeline.landings[index]! + 10);
      }
    } finally {
      source.remove();
    }
  });

  it.each([1, 2, 3])("shows each of %i shields still waiting when the next hit comes in another engine response", (waiting) => {
    // Several Urza's Armors each take 1 of the first hit; one shield takes all of the second.
    const specs = [{ source: 71, power: waiting + 1 }, { source: 72, power: 2 }];
    const preEventState = stateWithAttackers(specs);
    const responses: GameEvent[][] = [
      Array.from({ length: waiting + 1 }, (_, index) => shieldReport({ Player: 1 }, 71, 1, index === waiting ? 1 : 0, 100 + index)),
      [shieldReport({ Player: 1 }, 72, 2, 1)],
    ];
    const steps = responses.flatMap((events) => normalizeEvents(events, { preEventState, pacingMultipliers: PACING }));
    expect(steps).toHaveLength(2);

    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const timeline = play(steps, container, source);
      const [firstLanding, secondLanding] = timeline.landings as [number, number];
      // At its full time the last one would still wait when the second hit lands.
      expect(secondLanding - firstLanding).toBeLessThan(waiting * PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE);
      expect(timeline.samples.every((sample) => sample.rendered === sample.cues.length)).toBe(true);
      expect(timeline.samples.every((sample) => sample.readable.length <= 1)).toBe(true);
      const created = cuesCreated(timeline.samples);
      const readable = readableCueIds(timeline.samples).map((id) => created.find((cue) => cue.id === id)!);
      expect(readable.map(({ amount }) => amount)).toEqual([...Array<number>(waiting + 1).fill(1), 2]);
      for (const cue of readable) expect(readableSpan(timeline.samples, cue.id)).toBeGreaterThanOrEqual(80);
      const stamps = readable.map(({ stampsAt }) => stampsAt - timeline.origin);
      // The first is on its hit, the waiting ones are over before the next hit, whose own is on time.
      expect(stamps[0]! - firstLanding).toBeGreaterThanOrEqual(0);
      expect(stamps[0]! - firstLanding).toBeLessThanOrEqual(10);
      for (const stamp of stamps.slice(1, -1)) expect(stamp).toBeLessThan(secondLanding);
      expect(stamps.at(-1)! - secondLanding).toBeGreaterThanOrEqual(0);
      expect(stamps.at(-1)! - secondLanding).toBeLessThanOrEqual(10);
    } finally {
      source.remove();
    }
  });

  it("adds a waiting shield's amount to the next hit's when that hit lands at once", () => {
    const specs = [{ source: 81, power: 2 }, { source: 82, power: 4 }];
    const preEventState = stateWithAttackers(specs);
    const steps = [
      [shieldReport({ Player: 1 }, 81, 1, 0, 100), shieldReport({ Player: 1 }, 81, 1, 1, 101)],
      [shieldReport({ Player: 1 }, 82, 4, 1)],
    ].flatMap((events) => normalizeEvents(events, { preEventState, pacingMultipliers: PACING }));
    expect(steps).toHaveLength(2);

    const source = sourceElement();
    const amounts = () => usePreventionCues.getState().cues.map(({ amount, stampsAt }) => [amount, stampsAt <= performance.now()]);
    // Minimal quality shows no swing: each hit lands as its step starts.
    const land = (step: AnimationStep) => presentEffect(hitOf(step), { ...contextFor(step.effects, source), vfxQuality: "minimal" });
    render(<PreventionShieldLayer />);
    try {
      act(() => { land(steps[0]!); });
      expect(amounts()).toEqual([[1, true], [1, false]]);
      act(() => { vi.advanceTimersByTime(100); });
      act(() => { land(steps[1]!); });
      act(() => { vi.advanceTimersByTime(0); });
      expect(amounts()).toEqual([[5, true]]);
      act(() => { vi.advanceTimersByTime(PREVENTION_SHIELD_MS); });
      expect(amounts()).toEqual([]);
    } finally {
      source.remove();
    }
  });

  it("leaves a hit's own waiting shield its time when more of that hit starts", () => {
    const source = sourceElement();
    const preEventState = stateWithAttackers([{ source: 91, power: 2 }]);
    const [step] = normalizeEvents(
      [shieldReport({ Player: 1 }, 91, 1, 0, 100), shieldReport({ Player: 1 }, 91, 1, 1, 101)],
      { preEventState, pacingMultipliers: PACING },
    ) as [AnimationStep];
    try {
      presentEffect(hitOf(step), { ...contextFor(step.effects, source), vfxQuality: "minimal" });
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

  it("lets two different targets keep their own shields and takes neither away", () => {
    const specs = [
      { source: 41, power: 2 },
      { source: 42, power: 1 },
    ];
    const preEventState = stateWithAttackers(specs);
    const steps = normalizeEvents([
      shieldReport({ Player: 1 }, 41, 2, 1, 101),
      shieldReport({ Player: 0 }, 42, 1, 1, 102),
    ], { preEventState, pacingMultipliers: PACING });
    expect(steps).toHaveLength(2);

    const source = sourceElement();
    const { container } = render(<PreventionShieldLayer />);
    try {
      const timeline = play(steps, container, source);
      expect(timeline.samples.every((sample) => sample.rendered === sample.cues.length)).toBe(true);
      const cues = cuesCreated(timeline.samples);
      expect(cues.map(({ amount }) => amount)).toEqual([2, 1]);
      const [first, second] = cues as [PreventionCue, PreventionCue];
      expect(first.waitMs).toBe(0);
      expect(second.waitMs).toBe(0);
      expect(second.stampsAt - timeline.origin).toBeLessThanOrEqual(timeline.landings[1]! + 10);

      const bothUp = timeline.samples.find((sample) => sample.at === timeline.landings[1]! + 10)!;
      expect(bothUp.readable.map(({ amount }) => amount)).toEqual([2, 1]);
      // The first leaves on its own 800 ms, not when the second stamps.
      const firstEnds = timeline.landings[0]! + PREVENTION_SHIELD_MS;
      expect(timeline.samples.find((sample) => sample.at === firstEnds - 10)!.readable.map(({ amount }) => amount)).toContain(2);
      expect(timeline.samples.find((sample) => sample.at === firstEnds)!.readable.map(({ amount }) => amount)).not.toContain(2);
      expect(timeline.samples.find((sample) => sample.at === firstEnds)!.readable.map(({ amount }) => amount)).toContain(1);
    } finally {
      source.remove();
    }
  });

  it("lets two shields of a hit take the time until the next hit, either side of the 0.1 pace", () => {
    const specs = [51, 52, 53].map((source) => ({ source, power: 2 }));
    const preEventState = stateWithAttackers(specs);
    const events = specs.flatMap(({ source }, index) => [
      shieldReport({ Player: 1 }, source, 1, 0, 100 + index * 2),
      shieldReport({ Player: 1 }, source, 1, 1, 101 + index * 2),
    ]);
    const steps = normalizeEvents(events, { preEventState, pacingMultipliers: PACING });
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
      // No shield of a hit stamps later than the next hit lands.
      for (const cue of [a1, a2]) expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(secondLanding);
      for (const cue of [b1, b2]) expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(thirdLanding);
      for (const [cue, landing] of [[a1, firstLanding], [b1, secondLanding], [c1, thirdLanding]] as const) {
        expect(cue.stampsAt - timeline.origin).toBeGreaterThanOrEqual(landing);
        expect(cue.stampsAt - timeline.origin).toBeLessThanOrEqual(landing + 10);
      }
      // The last pair gets its normal time.
      expect([c1, c2].map(({ holdMs }) => holdMs)).toEqual([PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE]);
      expect(c2.stampsAt - c1.stampsAt).toBe(PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE);
    } finally {
      source.remove();
    }
  });
});
