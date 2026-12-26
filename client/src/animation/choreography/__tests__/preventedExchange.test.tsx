import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { TargetRef } from "../../../adapter/types.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { applyCardKnockback, applyCombatKnockback } from "../../../components/animation/CardSlamAnimation.tsx";
import type { CardVfxLayerHandle } from "../../../components/animation/cardVfx/CardVfxLayer.tsx";
import type { CardVfxSpec } from "../../../components/animation/cardVfx/cardVfxSpecs.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { batch, stateFor, stepsOf } from "../../../test/preventedDamageBatches.ts";
import { usePreventionCues } from "../../preventionCues.ts";
import { createCardVfxPresenter } from "../../presenters/cardVfx.ts";
import type { ChoreographyContext, ClassicPresenter, Point } from "../../presenters/types.ts";
import type { AnimationStep, StepEffect, VfxQuality } from "../../types.ts";
import { presentEffect } from "../index.ts";

const slams = vi.hoisted(() => ({ impacts: [] as (() => void)[] }));

vi.mock("../../../components/animation/CardSlamAnimation.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../components/animation/CardSlamAnimation.tsx")>();
  return {
    ...actual,
    applyCombatSlam: vi.fn((_element: HTMLElement, _objectId: number, _x: number, _y: number, _pace: number, _band: unknown, hit: () => void) => {
      slams.impacts.push(hit);
      return () => {};
    }),
    applyCombatKnockback: vi.fn(() => {}),
    applyCardSlam: vi.fn((_element: HTMLElement, _targetX: number, _targetY: number, _pace: number, onImpact: () => void) => {
      slams.impacts.push(onImpact);
      return true;
    }),
    applyCardKnockback: vi.fn(() => true),
  };
});

type Mode = "none" | "accept";
type BlowSpec = Extract<CardVfxSpec, { kind: "blow" }>;

interface Burst {
  source: string;
  target: string;
  amount: number;
  at: Point;
}

interface DamageLanding {
  at: Point;
  strength: number | undefined;
}

interface Outcome {
  shields: [string, number][];
  bursts: [string, string, number][];
  numbers: string[];
  burstAt: Point[];
  damageLandings: DamageLanding[];
}

interface Layer {
  handle: CardVfxLayerHandle;
  specs: CardVfxSpec[];
  fireImpacts: () => number;
}

/** Record each offer as it arrives and let the test trigger the layer's contact. */
function acceptingLayer(): Layer {
  const specs: CardVfxSpec[] = [];
  const impacts: (() => void)[] = [];
  const handle: CardVfxLayerHandle = {
    present(spec, _classic, onImpact) {
      specs.push(spec);
      if (onImpact) impacts.push(onImpact);
    },
  };
  return {
    handle,
    specs,
    fireImpacts: () => {
      const callbacks = impacts.splice(0);
      for (const callback of callbacks) callback();
      return callbacks.length;
    },
  };
}

interface MountedCards {
  elements: Map<number, HTMLElement>;
  rects: Map<number, DOMRect>;
}

function mountCards(cards: Record<string, string>): MountedCards {
  const elements = new Map<number, HTMLElement>();
  const rects = new Map<number, DOMRect>();
  Object.keys(cards).forEach((key, index) => {
    const id = Number(key);
    rects.set(id, new DOMRect(60 + index * 100, 100, 60, 80));
    const element = document.createElement("div");
    element.setAttribute("data-permanent-card", key);
    element.getBoundingClientRect = () => rects.get(id)!;
    document.body.append(element);
    elements.set(id, element);
  });
  return { elements, rects };
}

function classicFor(
  effect: StepEffect,
  cards: Record<string, string>,
  mount: MountedCards,
  shared: { bursts: Burst[]; numbers: string[]; damageLandings: DamageLanding[]; scheduled: (() => void)[] },
): ClassicPresenter {
  const nameOf = (id: number): string => cards[String(id)] ?? `object ${id}`;
  const targetNameOf = (target: TargetRef): string => "Object" in target ? nameOf(target.Object) : "player";
  const rectOf = (id: number): DOMRect => mount.rects.get(id) ?? new DOMRect(0, 0, 60, 80);
  const centerOf = (id: number): Point => {
    const rect = rectOf(id);
    return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
  };
  const positionOf = (target: TargetRef): Point => "Object" in target ? centerOf(target.Object) : { x: 900, y: 300 };
  const sourceName = effect.event.type === "DamageDealt" ? nameOf(effect.event.data.source_id) : "";
  const targetName = effect.event.type === "DamageDealt" ? targetNameOf(effect.event.data.target) : "";
  return {
    damageTargetPosition: (target: TargetRef) => positionOf(target),
    objectPosition: (id: number) => centerOf(id),
    objectRect: (id: number) => rectOf(id),
    snapshotRect: () => undefined,
    center: (rect: DOMRect) => ({ x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 }),
    cardElement: (id: number) => mount.elements.get(id) ?? null,
    playerHudPosition: () => ({ x: 900, y: 300 }),
    landDamageHit: ((at, amount, isPlayerTarget, _showNumber, strength) => {
      shared.numbers.push(`landDamageHit:${amount}:${isPlayerTarget}`);
      shared.damageLandings.push({ at, strength });
    }) satisfies ClassicPresenter["landDamageHit"],
    spawnFloat: (_position: Point, value: number, color: string) => {
      if (color === "#ef4444") shared.numbers.push(`float:${value}:${color}`);
    },
    scheduleStepTimeout: (callback: () => void) => {
      shared.scheduled.push(callback);
    },
    showVignette: () => {},
    clearVignette: () => {},
    screenShake: () => {},
    particles: {
      explosion: () => {},
      playerDamage: () => {},
      healEffect: () => {},
      summonBurst: () => {},
      slamImpact: (x: number, y: number, amount: number) => {
        shared.bursts.push({ source: sourceName, target: targetName, amount, at: { x, y } });
      },
      forgeStrike: () => {},
      forgeHeat: () => {},
      damageFlurry: () => {},
    },
  } as unknown as ClassicPresenter;
}

interface StepResult {
  before: Outcome;
  /** As it stands when the layer's contact is about to fire. */
  atContact: Outcome;
  after: Outcome;
  layerImpacts: number;
  classicImpacts: number;
}

function runStep(
  name: string,
  step: AnimationStep,
  mode: Mode,
  options: {
    vfxQuality?: VfxQuality;
    reduceMotion?: boolean;
    runScheduled?: boolean;
    beforeFire?: (mount: MountedCards) => void;
  } = {},
): StepResult {
  const { cards } = batch(name);
  const mount = mountCards(cards);
  const shared = {
    bursts: [] as Burst[],
    numbers: [] as string[],
    damageLandings: [] as DamageLanding[],
    scheduled: [] as (() => void)[],
  };
  const layer = mode === "accept" ? acceptingLayer() : undefined;
  slams.impacts = [];
  usePreventionCues.setState({ cues: [] });
  const targetNameOf = (target: TargetRef): string =>
    "Object" in target ? (cards[String(target.Object)] ?? `object ${target.Object}`) : "player";
  const outcome = (): Outcome => {
    const shields = usePreventionCues.getState().cues.map(({ target, amount }): [string, number] =>
      [targetNameOf(target), amount]);
    if (mode === "accept" && layer) {
      const specs = layer.specs.filter((spec): spec is BlowSpec => spec.kind === "blow");
      return {
        shields,
        bursts: specs.map((spec): [string, string, number] => [
          spec.sourceId === null ? "player" : (cards[String(spec.sourceId)] ?? `object ${spec.sourceId}`),
          targetNameOf(spec.target),
          spec.amount,
        ]),
        numbers: [...shared.numbers],
        burstAt: specs.map((spec) => spec.impactPosition ?? { x: Number.NaN, y: Number.NaN }),
        damageLandings: [...shared.damageLandings],
      };
    }
    return {
      shields,
      bursts: shared.bursts.map(({ source, target, amount }): [string, string, number] => [source, target, amount]),
      numbers: [...shared.numbers],
      burstAt: shared.bursts.map(({ at }) => at),
      damageLandings: [...shared.damageLandings],
    };
  };
  try {
    for (const effect of step.effects) {
      const context: ChoreographyContext = {
        stepEffects: step.effects,
        owningStepMs: step.duration,
        snapshotSeq: 1,
        pace: 1,
        vfxQuality: options.vfxQuality ?? "full",
        reduceMotion: options.reduceMotion ?? false,
        classic: classicFor(effect, cards, mount, shared),
        cardVfx: createCardVfxPresenter(() => layer?.handle ?? null),
      };
      presentEffect(effect, context);
    }
    const before = outcome();
    options.beforeFire?.(mount);
    const classicContacts = slams.impacts.splice(0);
    for (const impact of classicContacts) impact();
    if (options.runScheduled) {
      while (shared.scheduled.length > 0) {
        for (const callback of shared.scheduled.splice(0)) callback();
      }
    }
    const atContact = outcome();
    const layerImpacts = layer?.fireImpacts() ?? 0;
    return { before, atContact, after: outcome(), layerImpacts, classicImpacts: classicContacts.length };
  } finally {
    for (const element of mount.elements.values()) element.remove();
    usePreventionCues.setState({ cues: [] });
  }
}

function exchangeSteps(name: string, response = 0): AnimationStep[] {
  return stepsOf(name)[response]!.filter((step) =>
    step.effects.some(({ event }) => event.type === "DamageDealt" && "Object" in event.data.target));
}

const MODES: Mode[] = ["none", "accept"];

beforeEach(() => {
  vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
  vi.mocked(applyCombatKnockback).mockClear();
  vi.mocked(applyCardKnockback).mockClear();
  usePreventionCues.setState({ cues: [] });
});

afterEach(() => {
  document.body.replaceChildren();
  usePreventionCues.getState().clear();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
});

describe("an exchange whose lead was prevented in full", () => {
  it("splits the Kogla fight when an older host omits its batch ID", () => {
    const name = "kogla_gatta_and_awe_strike";
    const responses = batch(name).responses.map((response) => ({
      ...response,
      events: response.events.map((event) => {
        if (event.type !== "DamagePrevented") return event;
        const data = { ...event.data };
        delete data.damage_batch_id;
        return { ...event, data };
      }),
    }));
    const hits = stepsOf(name, { responses })[0]!.filter((step) =>
      step.effects.some(({ event }) => event.type === "DamageDealt"));
    expect(hits).toHaveLength(2);
  });

  it.each(MODES)("shows the real hit's burst once at the shared landing: awe_strike_exchange (%s)", (mode) => {
    const [step] = exchangeSteps("awe_strike_exchange");
    const { before, after } = runStep("awe_strike_exchange", step!, mode);

    expect(before).toMatchObject({ shields: [], bursts: [], numbers: [] });
    expect(after.shields).toEqual([["Grizzly Bears", 3]]);
    expect(after.bursts).toEqual([["Grizzly Bears", "Hill Giant", 2]]);
    expect(after.numbers).toEqual(["landDamageHit:2:false"]);
    // The first mounted card in this fixture is Hill Giant.
    expect(after.damageLandings).toEqual([{ at: { x: 90, y: 140 }, strength: 2 }]);
  });

  it.each(MODES)("shows one exchange's burst per blocker: awe_strike_two_blockers (%s)", (mode) => {
    const steps = exchangeSteps("awe_strike_two_blockers");
    expect(steps).toHaveLength(2);
    for (const step of steps) {
      const { before, after } = runStep("awe_strike_two_blockers", step, mode);
      const lead = step.effects.find(({ event }) => event.type === "DamageDealt" && event.data.amount === 0)!;
      expect(before).toMatchObject({ shields: [], bursts: [], numbers: [] });
      expect(after.shields).toEqual([["Grizzly Bears", lead.prevented![0]!]]);
      expect(after.bursts).toEqual([["Grizzly Bears", "War Mammoth", 2]]);
      expect(after.numbers).toEqual(["landDamageHit:2:false"]);
    }
  });

  it.each([
    ["awe_strike_blocker", 0, [["Hill Giant", 3]], [["Hill Giant", "War Mammoth", 3]], ["landDamageHit:3:false"]],
    ["altisaur_defends", 0, [["Colossal Dreadmaw", 2]], [["Hill Giant", "Colossal Dreadmaw", 1]], ["landDamageHit:1:false", "float:-6:#ef4444"]],
    ["altisaur_attacks", 0, [["Colossal Dreadmaw", 2]], [["Colossal Dreadmaw", "Hill Giant", 3]], ["landDamageHit:3:false", "float:-1:#ef4444"]],
    ["awe_strike_crusader", 1, [], [["Mirran Crusader", "Hill Giant", 2]], ["landDamageHit:2:false", "float:-3:#ef4444"]],
    ["awe_strike_first_striker", 1, [], [["Hill Giant", "White Knight", 3]], ["landDamageHit:3:false"]],
  ] as [string, number, [string, number][], [string, string, number][], string[]][])(
    "shows exactly one burst, the lead's own: %s",
    (name, response, shields, bursts, numbers) => {
      for (const mode of MODES) {
        const [step] = exchangeSteps(name, response);
        const { before, after } = runStep(name, step!, mode);

        // The New layer gets ordinary combat blows with their impact delay up front.
        expect(before).toMatchObject({ shields: [], bursts: mode === "accept" ? bursts : [], numbers: [] });
        expect(after.shields).toEqual(shields);
        expect(after.bursts).toEqual(bursts);
        expect(after.numbers).toEqual(numbers);
      }
    },
  );

  it("shows awe_strike_first_striker's first response as a shield only", () => {
    for (const mode of MODES) {
      const [step] = exchangeSteps("awe_strike_first_striker", 0);
      const { before, after } = runStep("awe_strike_first_striker", step!, mode);
      expect(before).toMatchObject({ shields: [], bursts: [], numbers: [] });
      expect(after.shields).toEqual([["Hill Giant", 2]]);
      expect(after.bursts).toEqual([]);
      expect(after.numbers).toEqual([]);
    }
  });

  it.each(MODES)("shows fog_two_targets' exchange as two shields and no burst (%s)", (mode) => {
    const [step] = exchangeSteps("fog_two_targets");
    const { before, after } = runStep("fog_two_targets", step!, mode);

    expect(before).toMatchObject({ shields: [], bursts: [], numbers: [] });
    expect(after.shields).toEqual([["Grizzly Bears", 2], ["War Mammoth", 2]]);
    expect(applyCombatKnockback).not.toHaveBeenCalled();
    expect(after.bursts).toEqual([]);
    expect(after.numbers).toEqual([]);
  });

  it.each(MODES)("shows fight_awe_strike like awe_strike_exchange (%s)", (mode) => {
    const [step] = exchangeSteps("fight_awe_strike");
    const { before, after } = runStep("fight_awe_strike", step!, mode);

    // Nothing here strikes with a card's own effect, so an accepting layer is handed the Bears' blow as
    // their hit sets off, timed to draw at contact. Card effects off, the burst waits for the landing.
    const launched = mode === "accept" ? [["Grizzly Bears", "Hill Giant", 2]] : [];
    expect(before).toMatchObject({ shields: [], bursts: launched, numbers: [] });
    expect(after.shields).toEqual([["Grizzly Bears", 3]]);
    expect(after.bursts).toEqual([["Grizzly Bears", "Hill Giant", 2]]);
    expect(after.numbers).toEqual(["landDamageHit:2:false"]);
  });

  it.each(MODES)("plays Ballista's stopped shot before the separate combat exchange (%s)", (mode) => {
    const name = "ballista_shot_then_combat";
    const { cards, responses } = batch(name);
    expect(responses).toHaveLength(1);
    const ballista = Number(Object.keys(cards).find((id) => cards[id] === "Walking Ballista"));
    const pre = stateFor(cards, responses[0]!.combat);
    useGameStore.setState({ gameState: { ...pre, stack: [buildStackEntry({ source_id: ballista })] } });

    const steps = exchangeSteps(name);
    expect(steps).toHaveLength(2);
    const [shot, combat] = steps;
    const hitsOf = (step: AnimationStep) => step.effects.flatMap(({ event }) =>
      event.type === "DamageDealt" ? [[event.data.is_combat, event.data.amount]] : []);
    expect(hitsOf(shot!)).toEqual([[false, 0]]);
    expect(hitsOf(combat!)).toEqual([[true, 3], [true, 3]]);

    const shotPlayed = runStep(name, shot!, mode);
    expect(shotPlayed.before).toMatchObject({ shields: [], bursts: [], numbers: [] });
    expect(shotPlayed.after).toMatchObject({ shields: [["Hill Giant", 1]], bursts: [], numbers: [] });

    const combatPlayed = runStep(name, combat!, mode);
    expect(combatPlayed.before).toMatchObject({ shields: [], numbers: [] });
    expect(combatPlayed.after).toMatchObject({
      shields: [],
      bursts: [["Hill Giant", "Walking Ballista", 3]],
      numbers: ["landDamageHit:3:false", "float:-3:#ef4444"],
    });
  });

  it.each(MODES)("lands both shields on Kogla's one fight contact (%s)", (mode) => {
    const name = "kogla_gatta_and_awe_strike";
    const { cards } = batch(name);
    const kogla = Number(Object.keys(cards).find((key) => cards[key] === "Kogla, the Titan Ape"));
    useGameStore.setState({
      gameState: { ...stateFor(cards, null), stack: [buildStackEntry({ source_id: kogla })] },
    });
    const steps = exchangeSteps(name);
    expect(steps).toHaveLength(1);
    const { before, atContact, after, layerImpacts, classicImpacts } = runStep(name, steps[0]!, mode);
    const empty = { shields: [], bursts: [], numbers: [], damageLandings: [] };
    expect(before).toMatchObject(empty);
    if (mode === "accept") {
      expect(atContact).toMatchObject(empty);
      expect(layerImpacts).toBe(1);
      expect(classicImpacts).toBe(0);
    } else {
      expect(classicImpacts).toBe(1);
    }
    expect(after).toMatchObject({
      ...empty,
      shields: [["Gatta and Luzzu", 7], ["Kogla, the Titan Ape", 1]],
    });
    expect(applyCardKnockback).not.toHaveBeenCalled();
    expect(applyCombatKnockback).not.toHaveBeenCalled();
    expect(vi.mocked(audioManager.playSfx).mock.calls.map(([event]) => event)).not.toContain("DamageDealt");
  });

  it("shows the Bears' burst when Kogla, whose own trigger started the fight, leads it for nothing", () => {
    const { cards } = batch("kogla_awe_strike");
    const kogla = Number(Object.keys(cards).find((key) => cards[key] === "Kogla, the Titan Ape"));
    const pre = stateFor(cards, null);
    // Kogla's trigger is resolving: as its source, Kogla is the half the card effects strike with.
    useGameStore.setState({ gameState: { ...pre, stack: [buildStackEntry({ source_id: kogla })] } });
    const [step] = exchangeSteps("kogla_awe_strike");
    const { before, atContact, after, layerImpacts } = runStep("kogla_awe_strike", step!, "accept");

    expect(before).toMatchObject({ shields: [], bursts: [], numbers: [] });
    // Still nothing when the strike is about to land, after every other callback has run.
    expect(atContact).toMatchObject({ shields: [], bursts: [], numbers: [] });
    expect(layerImpacts).toBe(1);
    expect(after.shields).toEqual([["Grizzly Bears", 7]]);
    expect(after.bursts).toEqual([["Grizzly Bears", "Kogla, the Titan Ape", 2]]);
    expect(after.numbers).toEqual(["landDamageHit:2:false"]);
  });

  it.each(MODES)("stands the burst where the struck card is drawn at that moment (%s)", (mode) => {
    const { cards } = batch("awe_strike_exchange");
    const hillGiantKey = Object.keys(cards).find((key) => cards[key] === "Hill Giant");
    if (hillGiantKey === undefined) throw new Error("no Hill Giant in the batch");
    const hillGiant = Number(hillGiantKey);
    const [step] = exchangeSteps("awe_strike_exchange");
    const moved = new DOMRect(300, 200, 60, 80);
    const { after } = runStep("awe_strike_exchange", step!, mode, {
      beforeFire: (mount) => { mount.rects.set(hillGiant, moved); },
    });

    expect(after.bursts).toEqual([["Grizzly Bears", "Hill Giant", 2]]);
    expect(after.burstAt).toEqual([{ x: 330, y: 240 }]);
  });

  it.each(MODES.flatMap((mode) => [
    { mode, vfxQuality: "full" as const, reduceMotion: true },
    { mode, vfxQuality: "minimal" as const, reduceMotion: false },
  ]))("shows the number and no burst at $vfxQuality with $mode layer", ({ mode, vfxQuality, reduceMotion }) => {
    const [step] = exchangeSteps("awe_strike_exchange");
    const { after } = runStep("awe_strike_exchange", step!, mode, {
      vfxQuality,
      reduceMotion,
      runScheduled: reduceMotion,
    });

    expect(after.bursts).toEqual([]);
    expect(after.numbers).toEqual(["landDamageHit:2:false"]);
  });
});
