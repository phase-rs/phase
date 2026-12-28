import { createRef } from "react";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { audioManager } from "../../../audio/AudioManager.ts";
import { presentGroupedDamageFlurry } from "../../../animation/choreography/groupedDamageFlurry.ts";
import { createCardVfxPresenter } from "../../../animation/presenters/cardVfx.ts";
import type { ClassicPresenter } from "../../../animation/presenters/types.ts";
import { usePreventionCues } from "../../../animation/preventionCues.ts";
import { stepLandings } from "../../../animation/stepLandings.ts";
import { GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS, type AnimationStep } from "../../../animation/types.ts";
import { batch, stepsOf } from "../../../test/preventedDamageBatches.ts";
import { ParticleCanvas, type ParticleCanvasHandle } from "../ParticleCanvas.tsx";
import { COMBAT_COLOR, DAMAGE_COLOR, damageFlurryProjectileCount, WHITE } from "../particleEffects.ts";
import type { RGB } from "../particleSystem.ts";

const DELAY = GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS;
const HITS = 12;
const FROM = { x: 10, y: 20 };
const TO = { x: 300, y: 200 };

const key = ({ r, g, b }: RGB) => `${r}, ${g}, ${b}`;

/** One mark on the particle canvas. `at` is the time since the flurry began. */
interface Mark {
  at: number;
  kind: "glow" | "stroke" | "fill";
  color: string;
  alpha: number;
  geometry: number[];
}

let clock = 0;
let nextFrame: FrameRequestCallback | null = null;
let marks: Mark[] = [];

/** A 2D context that records what is painted. A glow circle is a sprite image,
 *  so each sprite's color is remembered from its gradient. */
function fakeContexts() {
  const spriteColors = new WeakMap<HTMLCanvasElement, string>();
  const contexts = new WeakMap<HTMLCanvasElement, object>();
  return function getContext(this: HTMLCanvasElement) {
    let context = contexts.get(this);
    if (context) return context;
    let arc: number[] = [];
    const paint = (kind: Mark["kind"], color: string, alpha: number, geometry: number[]) =>
      marks.push({ at: clock - 1000, kind, color, alpha, geometry });
    const state = {
      globalAlpha: 1,
      globalCompositeOperation: "source-over",
      fillStyle: "",
      strokeStyle: "",
      lineWidth: 1,
      save() {},
      restore() {},
      setTransform() {},
      clearRect() {},
      fillRect() {},
      beginPath() {},
      arc: (x: number, y: number, radius: number) => {
        arc = [x, y, radius];
      },
      fill: () => paint("fill", state.fillStyle.replace(/^rgb\(|\)$/g, ""), state.globalAlpha, arc),
      stroke: () => paint("stroke", state.strokeStyle.replace(/^rgb\(|\)$/g, ""), state.globalAlpha, [...arc, state.lineWidth]),
      createRadialGradient: () => ({
        addColorStop: (_offset: number, color: string) => {
          spriteColors.set(this, color.replace(/^rgba\(|, [\d.]+\)$/g, ""));
        },
      }),
      drawImage: (sprite: HTMLCanvasElement, x: number, y: number, width: number) =>
        paint("glow", spriteColors.get(sprite)!, state.globalAlpha, [x, y, width]),
    };
    context = state;
    contexts.set(this, context);
    return context;
  };
}

/** Run `start` on a fresh real canvas and clock, then paint every frame until
 *  well after the longest effect has ended. */
function paintFrames(start: (handle: ParticleCanvasHandle) => (() => void) | void): Mark[] {
  clock = 1000;
  nextFrame = null;
  marks = [];
  const ref = createRef<ParticleCanvasHandle>();
  render(<ParticleCanvas ref={ref} />);
  const atContact = start(ref.current!);
  for (let at = 0; at <= DELAY + 600; at += 10) {
    clock = 1000 + at;
    if (at === DELAY && typeof atContact === "function") atContact();
    const frame = nextFrame as FrameRequestCallback | null;
    nextFrame = null;
    frame?.(clock);
  }
  cleanup();
  // A projectile finishing on the contact frame paints itself fully faded.
  return marks.filter((mark) => mark.alpha > 1e-6);
}

const flurry = (totalDamage: number) =>
  paintFrames((handle) => handle.damageFlurry([FROM], TO, HITS, totalDamage, DELAY));

/** The same flurry through the choreography, with the real particle canvas behind it. */
function presented(steps: AnimationStep[][], objectPosition: (sourceId: number) => typeof FROM = () => FROM, reduceMotion = false) {
  let cues: number[] = [];
  const painted = paintFrames((handle) => {
    const effect = steps.flat().flatMap(({ effects }) => effects)
      .find(({ event }) => event.type === "GroupedDamageFlurry")!;
    const timers: (() => void)[] = [];
    let layerImpact: (() => void) | undefined;
    const stepEffects = [effect];
    presentGroupedDamageFlurry(effect, {
      stepEffects,
      landings: stepLandings(stepEffects),
      owningStepMs: 500,
      snapshotSeq: 1,
      pace: 1,
      vfxQuality: "full",
      reduceMotion,
      classic: {
        particles: handle,
        damageTargetPosition: () => TO,
        playerHudPosition: () => TO,
        objectPosition,
        spawnFloat() {},
        showVignette() {},
        clearVignette() {},
        screenShake() {},
        scheduleStepTimeout: (callback: () => void) => {
          timers.push(callback);
        },
      } as unknown as ClassicPresenter,
      // A layer that accepts the blow draws its own impact, so Classic's does not.
      cardVfx: createCardVfxPresenter(() => ({
        present: (_spec, _classic, onImpact) => {
          layerImpact = onImpact;
        },
      })),
    } as Parameters<typeof presentGroupedDamageFlurry>[1]);
    return () => {
      if (layerImpact) layerImpact();
      else timers.shift()?.();
      cues = usePreventionCues.getState().cues.map((cue) => cue.amount);
    };
  });
  return { painted, cues };
}

const travel = (painted: Mark[]) => painted.filter((mark) => mark.at < DELAY);
/** Everything from contact on, but the trail sparks still fading out. */
const impact = (painted: Mark[]) => painted.filter((mark) => mark.at >= DELAY && mark.color !== key(COMBAT_COLOR));

function expectTravelOnly(painted: Mark[]) {
  const heads = painted.filter((mark) => mark.at === DELAY - 100 && mark.color === key(WHITE));
  expect(heads).toHaveLength(damageFlurryProjectileCount(HITS));
  expect(impact(painted)).toEqual([]);
  expect(painted.filter((mark) => mark.kind === "stroke" || mark.color === key(DAMAGE_COLOR))).toEqual([]);
}

function expectMixedTravel(steps: AnimationStep[][], landed: ReadonlySet<number>) {
  const { painted } = presented(steps, (sourceId) => ({
    x: FROM.x,
    y: landed.has(sourceId) ? FROM.y : 2 * TO.y - FROM.y,
  }));

  const heads = painted.filter((mark) => mark.at === DELAY - 100 && mark.color === key(WHITE));
  expect(heads).toHaveLength(damageFlurryProjectileCount(HITS));
  const sides = heads.map(({ geometry: [, y, size] }) => Math.sign(y + size / 2 - TO.y));
  expect(new Set(sides)).toEqual(new Set([-1, 1]));
}

beforeEach(() => {
  vi.spyOn(performance, "now").mockImplementation(() => clock);
  vi.spyOn(Math, "random").mockReturnValue(0.5);
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    nextFrame = callback;
    return 1;
  });
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(fakeContexts() as never);
  vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
  usePreventionCues.getState().clear();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("ParticleCanvas damage flurry", () => {
  it("flies the same projectiles and marks no contact when nothing landed", () => {
    const stopped = flurry(0);

    expectTravelOnly(stopped);
    expect(travel(stopped)).toEqual(travel(flurry(HITS)));
  });

  it("sizes the impact by the amount given, not by the hit count", () => {
    const five = flurry(5);

    expect(impact(five)).not.toEqual([]);
    expect(impact(five)).not.toEqual(impact(flurry(HITS)));
    expect(travel(five)).toEqual(travel(flurry(HITS)));
  });

  it("keeps an unprevented flurry's flash and ring at contact", () => {
    const contact = flurry(HITS).filter((mark) => mark.at === DELAY && mark.color !== key(COMBAT_COLOR));
    const intensity = HITS / 20;
    const alpha = 0.55 + intensity * 0.35;
    const glow = (radius: number, spread: number) => {
      const size = (radius + spread) * 2;
      return [TO.x - size / 2, TO.y - size / 2, size];
    };

    expect(contact.filter((mark) => mark.kind === "glow")).toEqual([
      { at: DELAY, kind: "glow", color: key(DAMAGE_COLOR), alpha, geometry: glow(24, 28) },
      { at: DELAY, kind: "glow", color: key(WHITE), alpha: alpha * 0.65, geometry: glow(24 * 0.35, 14) },
    ]);
    expect(contact.filter((mark) => mark.kind === "stroke" && mark.color === key(DAMAGE_COLOR))).toHaveLength(3);
  });

  it("shows a fully prevented flurry as travel and one shield", () => {
    const { painted, cues } = presented(stepsOf("fog_swarm"));

    expect(cues).toEqual([HITS]);
    expectTravelOnly(painted);
  });

  it("launches a mixed flurry from both landed and stopped sources within one projectile budget", () => {
    const name = "elves_mending_hands";
    const total = batch(name).responses[0]!.events.find((event) => event.type === "CombatDamageDealtToPlayer")!;
    const landed = new Set(total.data.source_amounts!.map(([sourceId]) => sourceId));
    expectMixedTravel(stepsOf(name), landed);
  });

  it("launches from both outcomes without an aggregate combat damage event", () => {
    const name = "elves_mending_hands";
    const events = batch(name).responses[0]!.events.filter((event) => event.type !== "CombatDamageDealtToPlayer");
    const landed = new Set(events.flatMap((event) =>
      event.type === "DamageDealt" && event.data.amount > 0 ? [event.data.source_id] : [],
    ));

    // Without declared attack order, the four stopped swings follow the eight landed hits.
    expectMixedTravel(stepsOf(name, { responses: [{ combat: null, events }] }), landed);
  });

  it("keeps the mixed flurry shield without trails or a landing burst under reduced motion", () => {
    const { painted, cues } = presented(stepsOf("elves_mending_hands"), undefined, true);
    expect(cues).toEqual([4]);
    expect(painted).toEqual([]);
  });

  it("bursts a partial flurry for what landed, with one shield for the rest", () => {
    const { painted, cues } = presented(stepsOf("elves_mending_hands"));

    expect(cues).toEqual([4]);
    expect(impact(painted)).toEqual(impact(flurry(8)));
    expect(impact(painted)).not.toEqual(impact(flurry(HITS)));
  });
});
