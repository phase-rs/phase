import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { act, createElement } from "react";

import type { GameEvent, GameObject, GameState, ReportedLife } from "../../../adapter/types.ts";
import { COMBAT_STRIKE_BANDS } from "../../combatStrike.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import type { CardVfxLayerHandle } from "../../../components/animation/cardVfx/CardVfxLayer.tsx";
import type { CardVfxSpec } from "../../../components/animation/cardVfx/cardVfxSpecs.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { type AnimationEvent, type StepEffect } from "../../types.ts";
import type { BatchTiming } from "../../batchTiming.ts";
import { FLIGHT_BATCH_MAX } from "../../../components/animation/cardVfx/cardFlightSpecs.ts";
import { createCardVfxPresenter } from "../../presenters/cardVfx.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../presenters/types.ts";
import { presentEffect } from "../index.ts";
import { stepLandings } from "../../stepLandings.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import { formatLifeReadout, useDisplayedLife } from "../../../hooks/useDisplayedLife.ts";

const slams = vi.hoisted(() => ({
  impact: null as (() => void) | null,
  knockbacks: 0,
}));

vi.mock("../../../components/animation/CardSlamAnimation.tsx", async (importOriginal) => {
  // This factory is hoisted above the file's imports, so the actual module can
  // only be reached through a dynamic import here.
  const actual = await importOriginal<typeof import("../../../components/animation/CardSlamAnimation.tsx")>();
  return {
    ...actual,
    applyCombatSlam: vi.fn((_element: HTMLElement, _objectId: number, _x: number, _y: number, _pace: number, _band: unknown, hit: () => void) => {
      slams.impact = hit;
      return () => {};
    }),
    applyCombatKnockback: vi.fn(() => {
      slams.knockbacks += 1;
      return () => {};
    }),
    applyCardSlam: vi.fn((
      _element: HTMLElement,
      _targetX: number,
      _targetY: number,
      _speedMultiplier: number,
      onImpact: () => void,
    ) => {
      slams.impact = onImpact;
      return true;
    }),
    applyCardKnockback: vi.fn(() => {
      slams.knockbacks += 1;
      return true;
    }),
  };
});

const X = 7;
const Y = 8;
const TOKEN = 9;

function boardObject(id: number, zone: GameObject["zone"] = "Battlefield"): GameObject {
  return buildGameObject({
    id,
    name: "Llanowar Elves",
    zone,
    display_visible_to_viewer: true,
  });
}

function gameState(...objects: GameObject[]): GameState {
  return buildGameState({ objects: buildObjectMap(...objects) });
}

function seed(pre: GameState | null, post: GameState | null): void {
  useGameStore.setState({ gameState: pre });
  useAnimationStore.getState().setAnimationNewState(post);
}

function rect(): DOMRect {
  return new DOMRect(10, 20, 63, 88);
}

/** Records every visible Classic call; timers run so a scheduled impact is
 *  recorded where it lands, not when it was scheduled. */
function recordingClassic(
  calls: string[],
  cardElement: (objectId: number) => HTMLElement | null = () => null,
): ClassicPresenter {
  return {
    spawnFloat: (_position, value, color) => calls.push(`float:${value}:${color}`),
    spawnDeathClone: () => calls.push("deathClone"),
    spawnReveal: () => calls.push("reveal"),
    spawnCastArc: (_from, _to, _snapshot, mode) => calls.push(`castArc:${mode}`),
    spawnHandDraw: () => calls.push("handDraw"),
    spawnQuietRemoval: (box) => calls.push(`quietRemoval:${box.look}:${box.cardName ?? "hidden"}`),
    quietRemovalPosition: () => rect(),
    presentingBounds: () => ({ left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight }),
    measureDrawHand: () => new Map(),
    spawnMillReveal: () => calls.push("millReveal"),
    spawnRippleReveal: () => calls.push("rippleReveal"),
    spawnMeldForge: () => calls.push("meldForge"),
    queuePendingDeath: () => calls.push("pendingDeath"),
    showVignette: (amount) => calls.push(`vignette:${amount}`),
    clearVignette: () => calls.push("clearVignette"),
    landDamageHit: (_position, amount, isPlayerTarget) =>
      calls.push(`landDamageHit:${amount}:${isPlayerTarget}`),
    particles: {
      explosion: () => calls.push("particles.explosion"),
      spellImpact: () => calls.push("particles.spellImpact"),
      playerDamage: () => calls.push("particles.playerDamage"),
      healEffect: () => calls.push("particles.healEffect"),
      summonBurst: () => calls.push("particles.summonBurst"),
      slamImpact: () => calls.push("particles.slamImpact"),
      forgeStrike: () => calls.push("particles.forgeStrike"),
      forgeHeat: () => calls.push("particles.forgeHeat"),
      damageFlurry: () => calls.push("particles.damageFlurry"),
    },
    screenShake: (intensity) => calls.push(`shake:${intensity}`),
    objectRect: () => rect(),
    snapshotRect: () => rect(),
    registryRect: () => rect(),
    objectPosition: () => ({ x: 50, y: 60 }),
    playerHudPosition: () => ({ x: 100, y: 120 }),
    stackPosition: () => ({ x: 300, y: 240 }),
    damageTargetPosition: () => ({ x: 200, y: 220 }),
    center: (value) => ({ x: value.x + value.width / 2, y: value.y + value.height / 2 }),
    cardElement,
    pileRect: () => null,
    scheduleStepTimeout: (callback, delay) => {
      setTimeout(callback, delay);
    },
  };
}

type LayerMode = "accept" | "decline";

function layerFor(mode: LayerMode) {
  const specs: CardVfxSpec[] = [];
  const handle: CardVfxLayerHandle = {
    present(spec, classic, onImpact) {
      specs.push(spec);
      // An accepted effect's impact is the layer's to time; land it at once.
      if (mode === "decline") classic();
      else onImpact?.();
    },
  };
  return { handle, specs };
}

interface RunOptions {
  cardElement?: (objectId: number) => HTMLElement | null;
}

function run(effect: StepEffect, mode: "none" | "decline" | "accept", options: RunOptions = {}) {
  const calls: string[] = [];
  const classic = recordingClassic(calls, options.cardElement);
  const layer = mode === "none" ? null : layerFor(mode);
  slams.impact = null;
  slams.knockbacks = 0;
  const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation((type, volume = 1) => {
    calls.push(`sfx:${type}:${volume}`);
  });
  const context: ChoreographyContext = {
    stepEffects: [effect],
    owningStepMs: 500,
    snapshotSeq: 1,
    pace: 1,
    vfxQuality: "full",
    reduceMotion: false,
    classic,
    cardVfx: createCardVfxPresenter(() => layer?.handle ?? null),
  };
  try {
    presentEffect(effect, context);
    // `presentEffect` assigns through the mock, which control-flow narrowing
    // from the reset above cannot see.
    const impact = slams.impact as (() => void) | null;
    slams.impact = null;
    impact?.();
    vi.runAllTimers();
    return { calls, specs: layer?.specs ?? [], knockbacks: slams.knockbacks };
  } finally {
    sfx.mockRestore();
  }
}

interface Case {
  name: string;
  effect: StepEffect;
  seed?: () => void;
  cardElement?: () => HTMLElement;
  /** Specs `cardVfxSpecFor` or the choreography offers an accepting layer. */
  specKinds: CardVfxSpec["kind"][];
  none: string[];
  accept: string[];
  knockbacks?: { none: number; decline: number; accept: number };
}

function effectFor(event: StepEffect["event"]): StepEffect {
  return { event, duration: 500 };
}

const flurry = effectFor({
  type: "GroupedDamageFlurry",
  data: { player_id: 1, source_ids: [X], total_damage: 9, hit_count: 3 },
});

const damageSource = boardObject(X);
const damageTarget = boardObject(Y);
const damageDealt = effectFor({
  type: "DamageDealt",
  data: { source_id: X, target: { Object: Y }, amount: 3, is_combat: false },
});
const slamAtCreature = effectFor({
  type: "DamageDealt",
  data: { source_id: X, target: { Object: Y }, amount: 3, is_combat: true },
});
const slamAtPlayer = effectFor({
  type: "DamageDealt",
  data: { source_id: X, target: { Player: 1 }, amount: 3, is_combat: true },
});

const lifeChanged = effectFor({ type: "LifeChanged", data: { player_id: 1, amount: 3 } });

const destroyed = effectFor({ type: "CreatureDestroyed", data: { object_id: X, source_id: null } });
const sacrificed = effectFor({ type: "PermanentSacrificed", data: { object_id: X, player_id: 0 } });

const spellCast = effectFor({
  type: "SpellCast",
  data: { card_id: X, controller: 0, object_id: X },
});

const turnStarted = effectFor({ type: "TurnStarted", data: { player_id: 0, turn_number: 1 } });

const zoneEntered = effectFor({
  type: "ZoneChanged",
  data: { object_id: X, from: "Stack", to: "Battlefield" },
});

const melded = effectFor({
  type: "Melded",
  data: { object_id: X, partner_id: Y, controller: 0 },
});

const tokenCreated = effectFor({
  type: "TokenCreated",
  data: { object_id: TOKEN, name: "Soldier", source_id: X },
});

const cardsRevealed = effectFor({
  type: "CardsRevealed",
  data: { player: 0, card_ids: [10], card_names: ["Opt"] },
});

const meldCalls = [
  "meldForge",
  "particles.forgeHeat",
  "sfx:DamageDealt:0.7",
  "particles.forgeStrike",
  "shake:light",
  "sfx:DamageDealt:0.7",
  "particles.forgeStrike",
  "shake:light",
  "sfx:DamageDealt:1",
  "particles.forgeStrike",
  "shake:medium",
  "particles.summonBurst",
];

const cases: Case[] = [
  {
    name: "GroupedDamageFlurry",
    effect: flurry,
    seed: () => seed(gameState(damageSource), gameState(damageSource)),
    specKinds: ["blow"],
    none: [
      "particles.damageFlurry",
      "sfx:DamageDealt:1",
      "float:-9:#ef4444",
      "particles.playerDamage",
      "vignette:9",
      "shake:light",
      "clearVignette",
    ],
    accept: [
      "particles.damageFlurry",
      "sfx:DamageDealt:1",
      "float:-9:#ef4444",
      "vignette:9",
      "shake:light",
      "clearVignette",
    ],
  },
  {
    name: "DamageDealt (damage cause)",
    effect: damageDealt,
    seed: () =>
      seed(
        buildGameState({
          objects: buildObjectMap(damageSource, damageTarget),
          stack: [buildStackEntry({ id: 30, source_id: X })],
        }),
        gameState(damageSource, damageTarget),
      ),
    specKinds: ["damage"],
    none: ["sfx:DamageDealt:1", "float:-3:#ef4444"],
    accept: ["landDamageHit:3:false"],
  },
  {
    name: "DamageDealt (creature-to-creature slam)",
    effect: slamAtCreature,
    seed: () => seed(gameState(damageSource, damageTarget), gameState(damageSource, damageTarget)),
    cardElement: boardObjectElement,
    specKinds: ["blow", "knockback"],
    none: ["particles.slamImpact", "landDamageHit:3:false"],
    accept: ["landDamageHit:3:false"],
    knockbacks: { none: 0, decline: 1, accept: 0 },
  },
  {
    name: "DamageDealt (creature-to-player slam)",
    effect: slamAtPlayer,
    seed: () => seed(gameState(damageSource), gameState(damageSource)),
    cardElement: boardObjectElement,
    specKinds: ["blow"],
    none: ["particles.playerDamage", "landDamageHit:3:true"],
    accept: ["landDamageHit:3:true"],
  },
  {
    name: "LifeChanged",
    effect: lifeChanged,
    seed: () => seed(gameState(), gameState()),
    specKinds: ["life"],
    none: ["float:3:#22c55e", "particles.healEffect"],
    accept: ["float:3:#22c55e"],
  },
  {
    name: "CreatureDestroyed",
    effect: destroyed,
    seed: () => seed(gameState(boardObject(X)), gameState()),
    specKinds: ["shatter"],
    none: ["particles.explosion", "pendingDeath"],
    accept: [],
  },
  {
    name: "PermanentSacrificed",
    effect: sacrificed,
    seed: () => seed(gameState(boardObject(X)), gameState(boardObject(X))),
    specKinds: ["dissolve"],
    none: ["particles.explosion", "deathClone"],
    accept: [],
  },
  {
    name: "SpellCast",
    effect: spellCast,
    seed: () =>
      seed(gameState(boardObject(X, "Hand")), gameState(boardObject(X, "Stack"))),
    specKinds: ["flight"],
    none: ["particles.spellImpact", "castArc:cast"],
    accept: [],
  },
  {
    name: "TurnStarted",
    effect: turnStarted,
    specKinds: [],
    none: [],
    accept: [],
  },
  {
    name: "ZoneChanged",
    effect: zoneEntered,
    seed: () => seed(gameState(boardObject(X, "Stack")), gameState(boardObject(X))),
    specKinds: ["flight"],
    none: ["reveal", "particles.summonBurst", "castArc:resolve-permanent"],
    accept: [],
  },
  {
    name: "Melded",
    effect: melded,
    seed: () => seed(gameState(boardObject(X), boardObject(Y)), gameState(boardObject(X))),
    specKinds: [],
    none: meldCalls,
    accept: meldCalls,
  },
  {
    name: "TokenCreated",
    effect: tokenCreated,
    seed: () => seed(gameState(boardObject(X)), gameState(boardObject(TOKEN))),
    specKinds: ["flight"],
    none: ["reveal", "particles.summonBurst"],
    accept: [],
  },
  {
    name: "CardsRevealed",
    effect: cardsRevealed,
    specKinds: [],
    none: ["rippleReveal"],
    accept: ["rippleReveal"],
  },
];

beforeEach(() => {
  vi.useFakeTimers();
  useGameStore.getState().reset();
  useAnimationStore.getState().clearQueue();
  useAnimationStore.getState().setAnimationNewState(null);
});

afterEach(() => {
  useAnimationStore.getState().clearQueue();
  useAnimationStore.getState().setAnimationNewState(null);
  useGameStore.getState().reset();
  document.body.replaceChildren();
  vi.clearAllMocks();
  vi.useRealTimers();
});

it("reuses the measured destination and public back when WebGL declines the viewer's draw", () => {
  const card = buildGameObject({
    id: X, name: "Llanowar Elves", owner: 0, zone: "Hand", display_visible_to_viewer: false,
  });
  seed(gameState({ ...card, zone: "Library" }), gameState(card));
  const effect = { ...effectFor({ type: "ZoneChanged", data: { from: "Library", to: "Hand", object_id: X } }), drawSound: true as const };
  const to = { x: 300, y: 40, w: 52, h: 73, angleDeg: 183 };
  const spawnHandDraw = vi.fn();
  const layer = layerFor("decline");
  presentEffect(effect, {
    stepEffects: [effect],
    owningStepMs: 450,
    snapshotSeq: 8,
    pace: 1,
    vfxQuality: "full",
    reduceMotion: false,
    classic: { ...recordingClassic([]), measureDrawHand: () => new Map([[X, to]]), spawnHandDraw },
    cardVfx: createCardVfxPresenter(() => layer.handle),
  });
  expect(layer.specs).toHaveLength(1);
  expect(spawnHandDraw).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    objectId: X, ownerId: 0, snapshotSeq: 8, from: null, to, snapshot: null, delayMs: 0,
  }));
});

describe("an opponent's counted draw", () => {
  // CR 121.2: the opponent's draw reaches this viewer as a count, "CardsDrawn { count: 1 }", and
  // the card's move is a face-down library-to-hand move with no card identity.
  const to = { x: 300, y: 40, w: 52, h: 73, angleDeg: -2 };

  function setup() {
    useGameStore.setState({ gameMode: "local" });
    const own = buildGameObject({
      id: X, name: "Llanowar Elves", owner: 0, zone: "Library", display_visible_to_viewer: true,
    });
    const hidden = buildGameObject({
      id: Y, name: "Hidden Card", owner: 1, zone: "Library", display_visible_to_viewer: false,
    });
    seed(gameState(own, hidden), gameState({ ...own, zone: "Hand" }, { ...hidden, zone: "Hand" }));
    const measureDrawHand = vi.fn((owner: number) => new Map(owner === 1 ? [[Y, to]] : [[X, to]]));
    const spawnHandDraw = vi.fn();
    const layer = layerFor("decline");
    const classic = { ...recordingClassic([]), measureDrawHand, spawnHandDraw };
    const contextFor = (stepEffects: StepEffect[], over: Partial<ChoreographyContext> = {}): ChoreographyContext => ({
      stepEffects, owningStepMs: 450, snapshotSeq: 8, pace: 1, vfxQuality: "full", reduceMotion: false,
      classic,
      cardVfx: createCardVfxPresenter(() => layer.handle),
      ...over,
    });
    const move = { ...effectFor({ type: "ZoneChanged", data: { object_id: Y, from: "Library", to: "Hand" } }), drawSound: true as const };
    const marker = effectFor({ type: "CardsDrawn", data: { player_id: 1, count: 1 } });
    return { measureDrawHand, spawnHandDraw, layer, contextFor, move, marker };
  }

  it("flies a face-down card from their library to their hand", () => {
    const { measureDrawHand, spawnHandDraw, contextFor, move, marker } = setup();
    expect(presentEffect(move, contextFor([move, marker]))).toBe(true);
    expect(measureDrawHand).toHaveBeenCalledExactlyOnceWith(1);
    expect(spawnHandDraw).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      objectId: Y, ownerId: 1, to, snapshot: null, delayMs: 0,
    }));
  });

  it("flies nothing under reduced motion or at animation speed zero", () => {
    const { measureDrawHand, spawnHandDraw, contextFor, move, marker } = setup();
    expect(presentEffect(move, contextFor([move, marker], { reduceMotion: true }))).toBe(false);
    const speed = usePreferencesStore.getState().animationSpeedMultiplier;
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    try {
      expect(presentEffect(move, contextFor([move, marker]))).toBe(false);
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier: speed });
    }
    expect(measureDrawHand).not.toHaveBeenCalled();
    expect(spawnHandDraw).not.toHaveBeenCalled();
  });

  it("flies nothing when the opponent's hand is not on screen to land in", () => {
    const { spawnHandDraw, contextFor, move, marker, measureDrawHand } = setup();
    measureDrawHand.mockReturnValue(new Map());
    expect(presentEffect(move, contextFor([move, marker]))).toBe(false);
    expect(spawnHandDraw).not.toHaveBeenCalled();
  });
});

it("flies Opt's drawn card but not Demonic Tutor's library-to-hand search", () => {
  useGameStore.setState({ gameMode: "local" });
  const tutorCard = buildGameObject({
    id: X, name: "Llanowar Elves", owner: 0, zone: "Library", display_visible_to_viewer: false,
  });
  const optCard = buildGameObject({
    id: Y, name: "Forest", owner: 0, zone: "Library", display_visible_to_viewer: false,
  });
  const pre = gameState(tutorCard, optCard);
  const post = gameState({ ...tutorCard, zone: "Hand" }, { ...optCard, zone: "Hand" });
  seed(pre, post);
  const to = { x: 300, y: 40, w: 52, h: 73, angleDeg: 0 };
  const measureDrawHand = vi.fn(() => new Map([[Y, to]]));
  const spawnHandDraw = vi.fn();
  const layer = layerFor("decline");
  const contextFor = (stepEffects: StepEffect[]): ChoreographyContext => ({
    stepEffects, owningStepMs: 450, snapshotSeq: 8, pace: 1, vfxQuality: "full", reduceMotion: false,
    classic: { ...recordingClassic([]), measureDrawHand, spawnHandDraw },
    cardVfx: createCardVfxPresenter(() => layer.handle),
  });

  // Demonic Tutor ("Search your library for a card, put that card into your hand, then shuffle.") fetches Llanowar Elves.
  // No CardDrawn: the move is an ordinary card flight, not a draw.
  const [tutorStep] = normalizeEvents([
    { type: "ZoneChanged", data: { object_id: X, from: "Library", to: "Hand" } },
  ], { preEventState: pre, postEventState: post });
  const tutorMove = tutorStep.effects[0];
  expect(tutorMove.drawFlight).toBeUndefined();
  expect(presentEffect(tutorMove, contextFor([tutorMove]))).toBe(true);
  expect(measureDrawHand).not.toHaveBeenCalled();
  expect(spawnHandDraw).not.toHaveBeenCalled();
  expect(layer.specs).toHaveLength(1);
  expect(layer.specs[0].kind).toBe("flight");
  expect(layer.specs[0]).not.toHaveProperty("draw");

  // Opt ("Scry 1. Draw a card.") draws a Forest; its move carries the paired draw treatment.
  const [optStep] = normalizeEvents([
    { type: "ZoneChanged", data: { object_id: Y, from: "Library", to: "Hand" } },
    { type: "CardDrawn", data: { object_id: Y, player_id: 0, nth_in_turn: 1, nth_in_step: 1 } },
  ], { preEventState: pre, postEventState: post });
  const optMove = optStep.effects[0];
  expect(optMove.drawSound).toBe(true);
  expect(presentEffect(optMove, contextFor([optMove]))).toBe(true);
  expect(measureDrawHand).toHaveBeenCalledExactlyOnceWith(0);
  expect(spawnHandDraw).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ objectId: Y, ownerId: 0 }));
  expect(layer.specs).toHaveLength(2);
  expect(layer.specs[1]).toMatchObject({
    kind: "flight",
    draw: expect.objectContaining({ timing: expect.objectContaining({ slotIndex: 0 }) }),
  });
});

describe("event choreographies under both presenters", () => {
  it("explodes once per battlefield summary when several members are sacrificed", () => {
    const tiles = [[X, Y], [TOKEN]].map((ids) => {
      const summary = document.createElement("span");
      summary.dataset.zoneSummary = "";
      const tile = document.createElement("button");
      tile.dataset.groupedIds = ids.join(" ");
      Object.defineProperty(tile, "offsetWidth", { value: 63 });
      tile.getBoundingClientRect = rect;
      summary.append(tile);
      document.body.append(summary);
      return summary;
    });
    try {
      const calls: string[] = [];
      const stepEffects = [X, TOKEN, Y].map((id) => effectFor({
        type: "PermanentSacrificed", data: { object_id: id, player_id: 0 },
      }));
      const context: ChoreographyContext = {
        stepEffects, owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: { ...recordingClassic(calls), snapshotRect: () => undefined, registryRect: () => undefined },
        cardVfx: createCardVfxPresenter(() => null),
      };
      for (const effect of stepEffects) presentEffect(effect, context);
      expect(calls).toEqual(["particles.explosion", "particles.explosion"]);
    } finally {
      for (const tile of tiles) tile.remove();
    }
  });

  it.each([1, 399])("presents one death for a collapsed loss of %i without veiling the survivor", (count) => {
    const members = Array.from({ length: count }, (_, i) => ({
      ...boardObject(100 + i), name: "Bear", is_token: true, display_source: "Token" as const,
    }));
    const survivor = { ...members[0], id: Y };
    seed(gameState(...members, survivor), gameState(survivor));
    const pile = boardObjectElement();
    pile.dataset.permanentCard = String(Y);
    pile.dataset.groupedIds = [Y, ...members.map((m) => m.id)].join(" ");
    Object.defineProperty(pile, "offsetWidth", { value: 63 });
    document.body.append(pile);
    const queuePendingDeath = vi.fn();
    const calls: string[] = [];
    try {
      const stepEffects = members.map(({ id }) => effectFor({
        type: "CreatureDestroyed", data: { object_id: id, source_id: null },
      }));
      const context: ChoreographyContext = {
        stepEffects, owningStepMs: 400, snapshotSeq: 1, pace: 1,
        vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recordingClassic(calls),
          snapshotRect: () => undefined,
          registryRect: () => undefined,
          queuePendingDeath,
        },
        cardVfx: createCardVfxPresenter(() => layerFor("decline").handle),
      };
      for (const effect of stepEffects) presentEffect(effect, context);
      expect(calls).toEqual(["particles.explosion"]);
      expect(queuePendingDeath).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
        snapshot: expect.objectContaining({ cardName: "Bear", isToken: true, objectId: members[0].id }),
        position: { x: 10, y: 20, width: 63, height: 88 },
      }));
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(Y)).toBe(false);
    } finally {
      pile.remove();
    }
  });

  it.each([["member", Y], ["representative", X]] as const)("plays a regrouped %s's death at the pile, not at its captured slot", (_role, shown) => {
    const member = { ...boardObject(X), name: "Bear", is_token: true, display_source: "Token" as const };
    const survivor = { ...member, id: Y };
    seed(gameState(member, survivor), gameState(survivor));
    // The card had its own slot when the update began; its pile has closed since.
    const oldSlot = new DOMRect(400, 20, 63, 88);
    const pile = boardObjectElement();
    pile.dataset.permanentCard = String(shown);
    pile.dataset.groupedIds = `${shown} ${shown === X ? Y : X}`;
    Object.defineProperty(pile, "offsetWidth", { value: 63 });
    document.body.append(pile);
    const queuePendingDeath = vi.fn();
    const explosion = vi.fn();
    const recorded = recordingClassic([]);
    try {
      const effect = effectFor({ type: "CreatureDestroyed", data: { object_id: X, source_id: null } });
      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recorded,
          particles: { ...recorded.particles, explosion },
          snapshotRect: () => oldSlot,
          queuePendingDeath,
        },
        cardVfx: createCardVfxPresenter(() => layerFor("decline").handle),
      });
      expect(explosion).toHaveBeenCalledOnce();
      expect(explosion.mock.calls[0].slice(0, 2)).toEqual([41.5, 64]);
      expect(queuePendingDeath).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
        snapshot: expect.objectContaining({ objectId: X }),
        position: { x: 10, y: 20, width: 63, height: 88 },
      }));
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(Y)).toBe(false);
    } finally {
      pile.remove();
    }
  });

  it("draws no death over neighbouring UI for a pile scrolled out of its split board", () => {
    const member = { ...boardObject(X), name: "Bear", is_token: true, display_source: "Token" as const };
    const survivor = { ...member, id: Y };
    seed(gameState(member, survivor), gameState(survivor));
    // The card showed in its own slot at combat; the viewer has since scrolled its pile out.
    const oldSlot = new DOMRect(10, 20, 63, 88);
    const scrollport = document.createElement("div");
    scrollport.setAttribute("data-split-seats", "");
    scrollport.getBoundingClientRect = () => new DOMRect(0, 0, 300, 600);
    const pile = boardObjectElement();
    pile.dataset.permanentCard = String(Y);
    pile.dataset.groupedIds = `${Y} ${X}`;
    pile.getBoundingClientRect = () => new DOMRect(400, 20, 63, 88);
    Object.defineProperty(pile, "offsetWidth", { value: 63 });
    scrollport.append(pile);
    document.body.append(scrollport);
    const queuePendingDeath = vi.fn();
    const explosion = vi.fn();
    const calls: string[] = [];
    const recorded = recordingClassic(calls);
    try {
      const effect = effectFor({ type: "CreatureDestroyed", data: { object_id: X, source_id: null } });
      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recorded,
          particles: { ...recorded.particles, explosion },
          snapshotRect: () => oldSlot,
          queuePendingDeath,
        },
        cardVfx: createCardVfxPresenter(() => layerFor("decline").handle),
      });
      expect(explosion).not.toHaveBeenCalled();
      expect(queuePendingDeath).not.toHaveBeenCalled();
      expect(calls).toEqual([]);
    } finally {
      scrollport.remove();
    }
  });

  it("still plays exactly one cue for a visible regrouped pile inside a split board", () => {
    const member = { ...boardObject(X), name: "Bear", is_token: true, display_source: "Token" as const };
    const survivor = { ...member, id: Y };
    seed(gameState(member, survivor), gameState(survivor));
    const oldSlot = new DOMRect(400, 20, 63, 88);
    const scrollport = document.createElement("div");
    scrollport.setAttribute("data-split-seats", "");
    scrollport.getBoundingClientRect = () => new DOMRect(0, 0, 300, 600);
    const pile = boardObjectElement();
    pile.dataset.permanentCard = String(Y);
    pile.dataset.groupedIds = `${Y} ${X}`;
    Object.defineProperty(pile, "offsetWidth", { value: 63 });
    scrollport.append(pile);
    document.body.append(scrollport);
    const queuePendingDeath = vi.fn();
    const explosion = vi.fn();
    const recorded = recordingClassic([]);
    try {
      const effect = effectFor({ type: "CreatureDestroyed", data: { object_id: X, source_id: null } });
      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recorded,
          particles: { ...recorded.particles, explosion },
          snapshotRect: () => oldSlot,
          queuePendingDeath,
        },
        cardVfx: createCardVfxPresenter(() => layerFor("decline").handle),
      });
      expect(explosion).toHaveBeenCalledOnce();
      expect(explosion.mock.calls[0].slice(0, 2)).toEqual([41.5, 64]);
      expect(queuePendingDeath).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
        snapshot: expect.objectContaining({ objectId: X }),
        position: { x: 10, y: 20, width: 63, height: 88 },
      }));
    } finally {
      scrollport.remove();
    }
  });

  it("draws no death over neighbouring UI for a summary tile scrolled out of its board", () => {
    seed(gameState(boardObject(X)), gameState());
    const scrollport = document.createElement("div");
    scrollport.setAttribute("data-board-scrollport", "");
    scrollport.getBoundingClientRect = () => new DOMRect(0, 0, 80, 80);
    const summary = document.createElement("span");
    summary.dataset.zoneSummary = "";
    const tile = document.createElement("button");
    tile.dataset.groupedIds = String(X);
    Object.defineProperty(tile, "offsetWidth", { value: 63 });
    tile.getBoundingClientRect = () => new DOMRect(100, 200, 80, 40);
    summary.append(tile);
    scrollport.append(summary);
    document.body.append(scrollport);
    const queuePendingDeath = vi.fn();
    const explosion = vi.fn();
    const calls: string[] = [];
    const recorded = recordingClassic(calls);
    try {
      const effect = effectFor({ type: "CreatureDestroyed", data: { object_id: X, source_id: null } });
      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recorded,
          particles: { ...recorded.particles, explosion },
          snapshotRect: () => new DOMRect(400, 20, 60, 90),
          queuePendingDeath,
        },
        cardVfx: createCardVfxPresenter(() => null),
      });
      expect(explosion).not.toHaveBeenCalled();
      expect(queuePendingDeath).not.toHaveBeenCalled();
      expect(calls).toEqual([]);
    } finally {
      scrollport.remove();
    }
  });

  it("plays a death in a summarised zone at the summary, at the card's own size", () => {
    seed(gameState(boardObject(X)), gameState());
    const summary = document.createElement("span");
    summary.dataset.zoneSummary = "";
    const tile = document.createElement("button");
    tile.dataset.groupedIds = String(X);
    Object.defineProperty(tile, "offsetWidth", { value: 63 });
    tile.getBoundingClientRect = () => new DOMRect(100, 200, 80, 40);
    summary.append(tile);
    document.body.append(summary);
    const queuePendingDeath = vi.fn();
    const explosion = vi.fn();
    const recorded = recordingClassic([]);
    try {
      const effect = effectFor({ type: "CreatureDestroyed", data: { object_id: X, source_id: null } });
      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recorded,
          particles: { ...recorded.particles, explosion },
          snapshotRect: () => new DOMRect(400, 20, 60, 90),
          queuePendingDeath,
        },
        cardVfx: createCardVfxPresenter(() => null),
      });
      expect(explosion).toHaveBeenCalledOnce();
      expect(explosion.mock.calls[0].slice(0, 2)).toEqual([140, 220]);
      expect(queuePendingDeath).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
        position: { x: 110, y: 175, width: 60, height: 90 },
      }));
    } finally {
      summary.remove();
    }
  });

  it.each([true, false])("shows a newly focused dying representative once and keeps the other pile independent (first: %s)", (first) => {
    const dying = [X, Y, TOKEN].map((id) => boardObject(id));
    const survivor = boardObject(10);
    seed(gameState(...dying, survivor), gameState(survivor));
    const piles = [[X, Y], [survivor.id, TOKEN]].map((ids) => {
      const pile = boardObjectElement();
      pile.dataset.permanentCard = String(ids[0]);
      pile.dataset.groupedIds = ids.join(" ");
      Object.defineProperty(pile, "offsetWidth", { value: 63 });
      document.body.append(pile);
      return pile;
    });
    const images: number[] = [];
    const calls: string[] = [];
    try {
      const stepEffects = (first ? [X, Y, TOKEN] : [Y, TOKEN, X]).map((id) => effectFor({
        type: "CreatureDestroyed", data: { object_id: id, source_id: null },
      }));
      const context: ChoreographyContext = {
        stepEffects, owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recordingClassic(calls),
          snapshotRect: () => undefined,
          registryRect: () => undefined,
          queuePendingDeath: ({ snapshot }) => images.push(snapshot.objectId),
        },
        cardVfx: createCardVfxPresenter(() => null),
      };
      for (const effect of stepEffects) presentEffect(effect, context);
      expect(images.sort((a, b) => a - b)).toEqual([X, TOKEN]);
      expect(calls).toEqual(["particles.explosion", "particles.explosion"]);
    } finally {
      for (const pile of piles) pile.remove();
    }
  });

  for (const testCase of cases) {
    it(`${testCase.name}: a declining layer records the Classic calls`, () => {
      testCase.seed?.();

      const none = run(testCase.effect, "none", { cardElement: testCase.cardElement });
      const decline = run(testCase.effect, "decline", { cardElement: testCase.cardElement });

      expect(none.specs).toEqual([]);
      expect(none.calls).toEqual(testCase.none);
      expect(decline.calls).toEqual(testCase.none);
      expect(none.knockbacks).toBe(testCase.knockbacks?.none ?? 0);
      expect(decline.knockbacks).toBe(testCase.knockbacks?.decline ?? 0);
    });

    it(`${testCase.name}: an accepting layer presents exactly its spec kinds`, () => {
      testCase.seed?.();

      const accept = run(testCase.effect, "accept", { cardElement: testCase.cardElement });

      expect(accept.specs.map((spec) => spec.kind)).toEqual(testCase.specKinds);
      expect(accept.calls).toEqual(testCase.accept);
      expect(accept.knockbacks).toBe(testCase.knockbacks?.accept ?? 0);
    });
  }

  it("does not knock back an attacker that is mid in-place swing", () => {
    const source = boardObjectElement();
    const target = boardObjectElement();
    target.setAttribute("data-slamming", "");

    const { knockbacks } = run(slamAtCreature, "decline", {
      cardElement: (objectId) => (objectId === X ? source : target),
    });

    expect(knockbacks).toBe(0);
  });
});

function boardObjectElement(): HTMLElement {
  const element = document.createElement("div");
  element.getBoundingClientRect = rect;
  document.body.append(element);
  return element;
}

describe("a combat pair's returning hit", () => {
  const band = COMBAT_STRIKE_BANDS.heavy;
  const strike = (source: number, target: number): StepEffect => ({
    ...effectFor({
      type: "DamageDealt",
      data: { source_id: source, target: { Object: target }, amount: 3, is_combat: true },
    }),
    strikeBand: band,
  });

  function present(
    cardElement: (objectId: number) => HTMLElement | null,
    effects: StepEffect[] = [strike(X, Y), strike(Y, X)],
  ) {
    const [out, back] = effects as [StepEffect, StepEffect?];
    const calls: string[] = [];
    const scheduled: { callback: () => void; delay: number }[] = [];
    const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    const context: ChoreographyContext = {
      stepEffects: effects,
      owningStepMs: 900,
      snapshotSeq: 1,
      pace: 0.5,
      vfxQuality: "full",
      reduceMotion: false,
      classic: {
        ...recordingClassic(calls, cardElement),
        scheduleStepTimeout: (callback, delay) => {
          scheduled.push({ callback, delay });
        },
      },
      cardVfx: createCardVfxPresenter(() => null),
    };
    presentEffect(out, context);
    const afterSlamStart = calls.length;
    if (back) presentEffect(back, context);
    sfx.mockRestore();
    const floats = () => calls.slice(afterSlamStart).filter((call) => /^(landDamageHit|float):/.test(call));
    return { calls, scheduled, floats };
  }

  it("shows its number when the slam lands, not when the step starts", () => {
    const { scheduled, floats } = present(() => boardObjectElement());

    expect(floats()).toEqual([]);
    expect(scheduled).toEqual([]);
    slams.impact!();
    // The return shows its number; only the lead hit shakes the board.
    expect(floats()).toEqual(["landDamageHit:3:false", "float:-3:#ef4444"]);
  });

  it("a noncombat pair beside a life change waits for the slam too", () => {
    // A fight whose returning fighter has lifelink (CR 120.3f).
    const fight = (source: number, target: number): StepEffect => effectFor({
      type: "DamageDealt",
      data: { source_id: source, target: { Object: target }, amount: 3, is_combat: false },
    });
    const gain = effectFor({ type: "LifeChanged", data: { player_id: 0, amount: 3 } });
    const { scheduled, floats } = present(() => boardObjectElement(), [fight(X, Y), fight(Y, X), gain]);

    expect(floats()).toEqual([]);
    expect(scheduled).toEqual([]);
    slams.impact!();
    // The return shows its number; only the lead hit shakes the board.
    expect(floats()).toEqual(["landDamageHit:3:false", "float:-3:#ef4444"]);
  });

  it("lands a combat impact on the visible blocker when the attacker is off screen", () => {
    const { calls } = present((id) => id === Y ? boardObjectElement() : null);
    expect(calls).toContain("particles.slamImpact");
    expect(calls).toContain("landDamageHit:3:false");
    expect(calls).toContain("float:-3:#ef4444");
  });

  it("keeps the burst off the life total a hit changes", () => {
    const box = (element: HTMLElement, bounds: DOMRect) => {
      element.getBoundingClientRect = () => bounds;
      Object.defineProperty(element, "offsetWidth", { configurable: true, value: bounds.width });
      return element;
    };
    const plate = box(document.createElement("div"), new DOMRect(100, 680, 600, 60));
    plate.dataset.playerHud = "1";
    const life = box(document.createElement("span"), new DOMRect(200, 700, 40, 20));
    life.dataset.lifeTotal = "1";
    plate.append(life);
    const attacker = box(document.createElement("div"), new DOMRect(170, 100, 100, 75));
    document.body.append(plate, attacker);
    try {
      const { specs } = run(slamAtPlayer, "accept", { cardElement: () => attacker });
      const blow = specs.find((spec) => spec.kind === "blow");
      // Above the number, by the radius of the burst's core and ring.
      expect(blow).toMatchObject({ impactPosition: { x: 220, y: 700 - 56 } });
    } finally {
      plate.remove();
      attacker.remove();
    }
  });

  it("shows the full hit on a player when the attacker is off screen", () => {
    const { calls, scheduled } = present(() => null, [slamAtPlayer]);
    expect(scheduled).toEqual([]);
    expect(calls).toEqual(["particles.playerDamage", "landDamageHit:3:true"]);
  });

  it("shows both numbers at once when no card can slam", () => {
    const { calls, scheduled } = present(() => null);

    expect(scheduled).toEqual([]);
    expect(calls.filter((call) => call.startsWith("float") || call.startsWith("landDamageHit"))).toHaveLength(2);
  });
});

/** Present with reduced motion on, recording the Classic calls it makes. */
function runStill(effect: StepEffect, cardElement: () => HTMLElement) {
  const calls: string[] = [];
  slams.impact = null;
  slams.knockbacks = 0;
  const context: ChoreographyContext = {
    stepEffects: [effect],
    owningStepMs: 500,
    snapshotSeq: 1,
    pace: 1,
    vfxQuality: "full",
    reduceMotion: true,
    classic: recordingClassic(calls, cardElement),
    cardVfx: createCardVfxPresenter(() => null),
  };
  presentEffect(effect, context);
  vi.runAllTimers();
  return { calls, knockbacks: slams.knockbacks };
}

describe("DamageDealt under reduced motion", () => {
  it("keeps the number and drops the swing, knockback and impact particles", () => {
    seed(gameState(damageSource, damageTarget), gameState(damageSource, damageTarget));

    const still = runStill(slamAtCreature, boardObjectElement);

    expect(still.calls).toEqual(["landDamageHit:3:false"]);
    expect(still.knockbacks).toBe(0);
  });

  it("keeps a player hit's number and vignette without the slam", () => {
    seed(gameState(damageSource), gameState(damageSource));

    const still = runStill(slamAtPlayer, () => document.createElement("div"));

    expect(still.calls).toEqual(["landDamageHit:3:true"]);
    expect(still.knockbacks).toBe(0);
  });

  it("lands the hit and the life total on the same frame", () => {
    const lifeEffect = effectFor({
      type: "LifeChanged",
      data: { player_id: 1, amount: -3, new_total: { total: 17 }, damage_source: X },
    });
    const effects = [slamAtPlayer, lifeEffect];
    seed(gameState(damageSource), gameState(damageSource));
    const calls: string[] = [];
    const delays: number[] = [];
    const classic: ClassicPresenter = {
      ...recordingClassic(calls),
      scheduleStepTimeout: (callback, delay) => {
        delays.push(delay);
        setTimeout(callback, delay);
      },
    };
    const context: ChoreographyContext = {
      stepEffects: effects,
      owningStepMs: 500,
      snapshotSeq: 1,
      pace: 1,
      vfxQuality: "full",
      reduceMotion: true,
      classic,
      cardVfx: createCardVfxPresenter(() => null),
    };

    for (const effect of effects) presentEffect(effect, context);

    // Only the still hit owns a timer. Its report lands the total and feedback.
    expect(delays).toEqual([200]);

    vi.runAllTimers();
    expect(calls).toContain("landDamageHit:3:true");
    expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(17);
  });
});

describe("classic spell flights", () => {
  function flightPoints(effect: StepEffect, post: GameState, pre: GameState) {
    seed(pre, post);
    const arcs: { from: { x: number; y: number }; to: { x: number; y: number } }[] = [];
    const classic: ClassicPresenter = {
      ...recordingClassic([]),
      stackPosition: () => ({ x: 321, y: 123 }),
      spawnCastArc: (from, to) => arcs.push({ from, to }),
    };
    presentEffect(effect, {
      stepEffects: [effect],
      owningStepMs: 500,
      snapshotSeq: 1,
      pace: 1,
      vfxQuality: "full",
      reduceMotion: false,
      classic,
      cardVfx: createCardVfxPresenter(() => null),
    });
    return arcs;
  }

  it("lands a cast on the measured stack instead of the assumed point", () => {
    const arcs = flightPoints(
      spellCast,
      gameState(boardObject(X, "Stack")),
      gameState(boardObject(X, "Hand")),
    );

    expect(arcs).toEqual([{ from: { x: 50, y: 60 }, to: { x: 321, y: 123 } }]);
  });

  it("flies a resolving spell in from the measured stack", () => {
    const arcs = flightPoints(
      zoneEntered,
      gameState(boardObject(X)),
      gameState(boardObject(X, "Stack")),
    );

    expect(arcs).toEqual([{ from: { x: 321, y: 123 }, to: { x: 50, y: 60 } }]);
  });
});

describe("quiet removal presentation", () => {
  it.each([
    [40, 1, false, 800], [80, 1, false, 800], [40, 0.5, false, 400], [80, 2, false, 1600], [40, 1, true, null],
  ] as const)("times the last of %i exiles at pace %s (reduced motion %s)", (count, pace, reduceMotion, lastDelay) => {
    const ids = Array.from({ length: count }, (_, index) => 300 + index);
    seed(gameState(...ids.map((id) => boardObject(id))), gameState(...ids.map((id) => boardObject(id, "Exile"))));
    const [step] = normalizeEvents(ids.map((id): GameEvent => ({
      type: "ZoneChanged", data: { object_id: id, from: "Battlefield", to: "Exile" },
    })), { quietRemovalPresentation: "classic" });
    const delays: number[] = [];
    const classic: ClassicPresenter = { ...recordingClassic([]), spawnQuietRemoval: (box) => delays.push(box.delayMs) };
    for (const effect of step.effects) {
      presentEffect(effect, {
        stepEffects: step.effects, owningStepMs: step.duration, snapshotSeq: 1, pace,
        vfxQuality: "full", reduceMotion, classic,
        cardVfx: createCardVfxPresenter(() => layerFor("decline").handle),
      });
    }
    if (lastDelay === null) expect(delays).toEqual([]);
    else {
      expect(delays).toHaveLength(count);
      expect(Math.max(...delays)).toBeCloseTo(lastDelay);
    }
  });

  it("offers the presenter's board bounds with a quiet removal's veil lifetime", () => {
    const move = effectFor({ type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } });
    seed(gameState(boardObject(X)), gameState(boardObject(X, "Exile")));
    const layer = layerFor("accept");
    const bounds = { left: 16, top: 24, right: 1000, bottom: 720 };
    const classic: ClassicPresenter = { ...recordingClassic([]), presentingBounds: () => bounds };

    presentEffect(move, {
      stepEffects: [move],
      owningStepMs: 500,
      snapshotSeq: 1,
      pace: 1,
      vfxQuality: "full",
      reduceMotion: false,
      classic,
      cardVfx: createCardVfxPresenter(() => layer.handle),
    });

    expect(layer.specs).toHaveLength(1);
    expect(layer.specs[0]).toMatchObject({ kind: "dissolve", removal: { bounds } });
  });

  it.each([["Battlefield", "quietRemoval:exile:"], ["Hand", undefined]] as const)(
    "with the card shown in the %s, presents its exile from the battlefield as %s",
    (shownIn, cue) => {
      const move = effectFor({ type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } });
      seed(gameState(boardObject(X, shownIn)), gameState(boardObject(X, "Exile")));
      const calls: string[] = [];
      presentEffect(move, {
        stepEffects: [move],
        owningStepMs: 500,
        snapshotSeq: 1,
        pace: 1,
        vfxQuality: "full",
        reduceMotion: false,
        classic: recordingClassic(calls),
        cardVfx: createCardVfxPresenter(() => layerFor("decline").handle),
      });
      const boxes = calls.filter((call) => call.startsWith("quietRemoval:"));
      expect(boxes).toHaveLength(cue ? 1 : 0);
      if (cue) expect(boxes[0]).toContain(cue);
      expect(boxes.join()).not.toContain("hidden");
    },
  );
});

describe("a step's mill batch", () => {
  const STEP_MS = 400;

  /** 8 players milling 3 cards each, or `count` cards spread over the seats. */
  function millEvents(count: number): AnimationEvent[] {
    return Array.from({ length: count }, (_, index): AnimationEvent => ({
      type: "ZoneChanged",
      data: { object_id: 100 + index, from: "Library", to: "Graveyard" },
    }));
  }

  function ownedCard(id: number, zone: "Library" | "Graveyard", owner: number): GameObject {
    return buildGameObject({
      id,
      name: `Milled ${id}`,
      zone,
      owner,
      display_visible_to_viewer: true,
    });
  }

  /** Present every mill in one step and record what each presenter was told. */
  function presentMills(events: AnimationEvent[], mode: "none" | "accept") {
    seed(
      gameState(...events.map((_, i) => ownedCard(100 + i, "Library", Math.floor(i / 3)))),
      gameState(...events.map((_, i) => ownedCard(100 + i, "Graveyard", Math.floor(i / 3)))),
    );
    const calls: string[] = [];
    const timings: BatchTiming[] = [];
    const classic: ClassicPresenter = {
      ...recordingClassic(calls),
      spawnMillReveal: (_cards, timing) => {
        timings.push(timing);
      },
    };
    const layer = mode === "accept" ? layerFor("accept") : null;
    const context: ChoreographyContext = {
      stepEffects: events.map(effectFor),
      owningStepMs: STEP_MS,
      snapshotSeq: 1,
      pace: 1,
      vfxQuality: "full",
      reduceMotion: false,
      classic,
      cardVfx: createCardVfxPresenter(() => layer?.handle ?? null),
    };
    for (const effect of context.stepEffects) presentEffect(effect, context);
    return { calls, specs: layer?.specs ?? [], timings };
  }

  it("tells a mill handed back late how far into its step it is", () => {
    const now = vi.spyOn(performance, "now").mockReturnValue(1000);
    seed(
      gameState(ownedCard(100, "Library", 0)),
      gameState(ownedCard(100, "Graveyard", 0)),
    );
    const timings: BatchTiming[] = [];
    const handedBack: (() => void)[] = [];
    const context: ChoreographyContext = {
      stepEffects: millEvents(1).map(effectFor),
      owningStepMs: STEP_MS,
      snapshotSeq: 1,
      pace: 1,
      vfxQuality: "full",
      reduceMotion: false,
      classic: {
        ...recordingClassic([]),
        spawnMillReveal: (_cards, timing) => {
          timings.push(timing);
        },
      },
      cardVfx: {
        available: true,
        present: (_spec, classic) => {
          handedBack.push(classic);
        },
        presentBlow: (_spec, classic) => classic,
      },
    };
    presentEffect(context.stepEffects[0]!, context);
    expect(handedBack).toHaveLength(1);

    now.mockReturnValue(1120);
    handedBack[0]!();

    expect(timings.map((timing) => timing.elapsedMs)).toEqual([120]);
    now.mockRestore();
  });

  it("gives 8 players' three-card mills one table-wide batch to stagger inside the step", () => {
    const { timings } = presentMills(millEvents(24), "none");

    expect(timings.map((timing) => timing.index)).toEqual(Array.from({ length: 24 }, (_, i) => i));
    expect(timings.every((timing) => timing.size === 24)).toBe(true);
    expect(timings.every((timing) => timing.stepMs === STEP_MS)).toBe(true);
  });

  it("gives the New style's Classic overflow the same batch, so its last cards leave inside the step", () => {
    const count = FLIGHT_BATCH_MAX + 2;
    const { specs, timings } = presentMills(millEvents(count), "accept");

    // The first 12 fly in the WebGL layer; the rest present Classic.
    expect(specs).toHaveLength(FLIGHT_BATCH_MAX);
    expect(timings.map((timing) => timing.index)).toEqual([FLIGHT_BATCH_MAX, FLIGHT_BATCH_MAX + 1]);
    expect(timings.every((timing) => timing.size === count)).toBe(true);
    expect(timings.every((timing) => timing.stepMs === STEP_MS)).toBe(true);

    // Every WebGL flight, and the Classic cards after the cap, leaves inside
    // the step's first half; none inherits an uncapped index * stagger.
    const lastFlightIndex = FLIGHT_BATCH_MAX - 1;
    const lastFlight = specs[lastFlightIndex];
    const lastFlightDelay = lastFlight?.kind === "flight" ? lastFlight.delayMs : Number.NaN;
    expect(lastFlightDelay).toBeCloseTo((lastFlightIndex * (STEP_MS / 2)) / (count - 1), 8);
    expect(lastFlightDelay).toBeLessThanOrEqual(STEP_MS / 2);
    expect(timings[timings.length - 1]?.index).toBe(count - 1);
  });
});

function SharedLifeReadout({ playerId }: { playerId: number }) {
  return createElement("span", { "data-testid": `shared-life-${playerId}` }, formatLifeReadout(useDisplayedLife(playerId)));
}

describe("engine-published shared-life impacts", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    useAnimationStore.getState().clearQueue();
    useGameStore.setState({
      engineCommitEpoch: 4,
      gameState: gameStateFactory.withPlayers(
        { id: 0, life: 15 }, { id: 1, life: 15 },
        { id: 2, life: 15 }, { id: 3, life: 15 },
      ).build({
        derived: { shared_life: [
          { members: [0, 1], current: 30, starting: 30 },
          { members: [2, 3], current: 30, starting: 30 },
        ] },
      }),
    });
  });
  afterEach(() => {
    cleanup();
    useAnimationStore.getState().clearQueue();
    useGameStore.getState().reset();
    vi.clearAllTimers();
    vi.useRealTimers();
  });

  it.each([[-3, 27], [3, 37]])("publishes amount %i's supplied total atomically to its whole side", (amount, total) => {
    render(createElement("div", null, ...[0, 1, 2, 3].map((id) => createElement(SharedLifeReadout, { key: id, playerId: id }))));
    const notifications: Array<Array<[number, ReportedLife]>> = [];
    const unsubscribe = useAnimationStore.subscribe((state, previous) => {
      if (state.displayedLife !== previous.displayedLife) {
        notifications.push([...state.displayedLife!.totals]);
      }
    });
    act(() => {
      run(effectFor({ type: "LifeChanged", data: { player_id: 0, amount, new_total: { total } } }), "none");
    });
    unsubscribe();
    expect(notifications).toEqual([[[0, { total }], [1, { total }]]]);
    for (const id of [0, 1]) expect(screen.getByTestId(`shared-life-${id}`).textContent).toBe(String(total));
    for (const id of [2, 3]) expect(screen.getByTestId(`shared-life-${id}`).textContent).toBe("30");
    expect(useGameStore.getState().gameState?.derived?.shared_life?.[0].current).toBe(30);
  });

  it("binds members and epoch at scheduling and discards an older callback", () => {
    const callbacks: Array<() => void> = [];
    const calls: string[] = [];
    const context: ChoreographyContext = {
      stepEffects: [], owningStepMs: 500, snapshotSeq: 1, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic(calls), scheduleStepTimeout: (callback) => callbacks.push(callback) },
      cardVfx: createCardVfxPresenter(() => null),
    };
    const effect = effectFor({ type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: { total: 27 } } });
    const hit = effectFor({ type: "DamageDealt", data: { source_id: X, target: { Player: 0 }, amount: 3, is_combat: true } });
    const effects = [hit, effect];
    const landings = stepLandings(effects);
    callbacks.push(landings.registerHit(hit, () => {}));
    presentEffect(effect, { ...context, stepEffects: effects });
    expect(callbacks).toHaveLength(1);
    // Same-epoch membership is latched, not reselected from a different snapshot.
    useGameStore.setState({ gameState: gameStateFactory.withPlayers(0, 1, 2, 3).build() });
    callbacks[0]();
    expect([...useAnimationStore.getState().displayedLife!.totals]).toEqual([[0, { total: 27 }], [1, { total: 27 }]]);
    // A different hit is still pending under epoch 4 when epoch 5 commits.
    const pendingStep = [hit, effect];
    callbacks.push(stepLandings(pendingStep).registerHit(hit, () => {}));
    presentEffect(effect, { ...context, stepEffects: pendingStep });
    useGameStore.setState({ engineCommitEpoch: 5 });
    useAnimationStore.getState().recordDisplayedLife([0, 1], { total: 35 }, 5, 0, 1);
    callbacks[1]();
    expect([...useAnimationStore.getState().displayedLife!.totals]).toEqual([[0, { total: 35 }], [1, { total: 35 }]]);
  });

  it.each([false, true])("ignores a late same-epoch callback for a shared side: %s", (shared) => {
    if (!shared) {
      useGameStore.setState({ gameState: gameStateFactory.withPlayers(0, 1, 2).build() });
    }
    render(createElement("div", null, ...[0, 1, 2].map((id) =>
      createElement(SharedLifeReadout, { key: id, playerId: id }))));
    const callbacks: Array<() => void> = [];
    const context: ChoreographyContext = {
      stepEffects: [], owningStepMs: 500, snapshotSeq: 1, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), scheduleStepTimeout: (callback) => callbacks.push(callback) },
      cardVfx: createCardVfxPresenter(() => null),
    };
    const effects = normalizeEvents([
      { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: { total: shared ? 27 : 17 } } },
      { type: "LifeChanged", data: { player_id: shared ? 1 : 0, amount: -1, new_total: { total: shared ? 26 : 16 } } },
    ]).flatMap((step) => step.effects);
    for (const effect of effects) {
      const hit = effectFor({ type: "DamageDealt", data: { source_id: X, target: { Player: 0 }, amount: 3, is_combat: true } });
      const step = [hit, effect];
      callbacks.push(stepLandings(step).registerHit(hit, () => {}));
      presentEffect(effect, { ...context, stepEffects: step });
    }
    expect(callbacks).toHaveLength(2);
    act(() => { callbacks[1](); });
    expect(screen.getByTestId("shared-life-0").textContent).toBe(shared ? "26" : "16");
    act(() => { callbacks[0](); });
    expect(screen.getByTestId("shared-life-0").textContent).toBe(shared ? "26" : "16");
    expect(screen.getByTestId("shared-life-1").textContent).toBe(shared ? "26" : "20");
    expect(screen.getByTestId("shared-life-2").textContent).toBe(shared ? "30" : "20");
  });

  it("still presents an old event without inventing a total", () => {
    const { calls } = run(effectFor({ type: "LifeChanged", data: { player_id: 0, amount: 3 } }), "none");
    expect(calls).toContain("float:3:#22c55e");
    expect(useAnimationStore.getState().displayedLife).toBeNull();
  });
});

describe("a lifelink gain presented with the hits of its source", () => {
  afterEach(() => {
    cleanup();
    useAnimationStore.getState().clearQueue();
    useGameStore.getState().reset();
  });

  // Child of Night ("Lifelink") is source X, Flying Men ("Flying") is source Y, both seat 0's;
  // they hit seat 1. The gain is seat 0's.
  const hitOf = (source: number, player: number, amount: number) =>
    effectFor({ type: "DamageDealt", data: { source_id: source, target: { Player: player }, amount, is_combat: true } });
  const namedGain = (source: number | undefined, player = 0) =>
    effectFor({ type: "LifeChanged", data: { player_id: player, amount: 2, new_total: { total: 22 }, damage_source: source } });

  function landingsOf(effects: StepEffect[], life: StepEffect) {
    const landings = stepLandings(effects);
    const landed: string[] = [];
    landings.presentLife(life, () => landed.push("gain"));
    const hit = (effect: StepEffect) => landings.registerHit(effect, () => {});
    return { landed, hit };
  }

  it("C7: lands once all of its own source's hits have, and not on another source's", () => {
    const own = hitOf(X, 1, 2);
    const other = hitOf(Y, 1, 1);
    const gain = namedGain(X);
    const { landed, hit } = landingsOf([own, other, gain], gain);
    const landOwn = hit(own);
    const landOther = hit(other);

    landOther();
    expect(landed).toEqual([]);
    landOwn();
    expect(landed).toEqual(["gain"]);
  });

  it("C7: waits for every hit of its source, on whatever it hit", () => {
    const onPlayer = hitOf(X, 1, 2);
    const onCreature = effectFor({ type: "DamageDealt", data: { source_id: X, target: { Object: TOKEN }, amount: 1, is_combat: true } });
    const gain = namedGain(X);
    const { landed, hit } = landingsOf([onPlayer, onCreature, gain], gain);
    const landPlayer = hit(onPlayer);
    const landCreature = hit(onCreature);

    landPlayer();
    expect(landed).toEqual([]);
    landCreature();
    expect(landed).toEqual(["gain"]);
  });

  it("C7: with none of its source's hits in the step it waits for every hit, as before", () => {
    const first = hitOf(Y, 1, 1);
    const second = hitOf(Y, 1, 2);
    const gain = namedGain(TOKEN);
    const { landed, hit } = landingsOf([first, second, gain], gain);
    const landFirst = hit(first);
    const landSecond = hit(second);

    landFirst();
    expect(landed).toEqual([]);
    landSecond();
    expect(landed).toEqual(["gain"]);
  });

  it("C7: an unnamed gain on a hit's own seat still lands on that seat's first hit", () => {
    const first = hitOf(X, 1, 2);
    const second = hitOf(Y, 1, 1);
    const gain = namedGain(undefined, 1);
    const { landed, hit } = landingsOf([first, second, gain], gain);
    hit(second);
    const landFirst = hit(first);

    landFirst();
    expect(landed).toEqual(["gain"]);
  });

  it("C12: a self-aimed lifelink step shows the gain's number and heal, and the loss only through its hit", () => {
    // Archangel of Wrath ("Flying, lifelink"), kicked, aimed at its own controller, seat 0.
    useGameStore.setState({ gameState: gameStateFactory.withPlayers(0, 1).build(), engineCommitEpoch: 1 });
    const hit = effectFor({ type: "DamageDealt", data: { source_id: X, target: { Player: 0 }, amount: 2, is_combat: false } });
    const loss = effectFor({ type: "LifeChanged", data: { player_id: 0, amount: -2, new_total: { total: 18 }, damage_source: X } });
    const gain = namedGain(X);
    const effects = [hit, loss, gain];
    const calls: string[] = [];
    const context: ChoreographyContext = {
      stepEffects: effects, owningStepMs: 500, snapshotSeq: 1, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: recordingClassic(calls),
      cardVfx: createCardVfxPresenter(() => null),
    };
    const landHit = stepLandings(effects).registerHit(hit, () => {});

    presentEffect(loss, context);
    presentEffect(gain, context);
    landHit();

    // Reach-guard: both changes were presented (the step holds both).
    expect(calls.filter((call) => call.startsWith("float"))).toEqual(["float:2:#22c55e"]);
    expect(calls).toContain("particles.healEffect");
  });
});

describe("a reciprocal pair's lifelink gains, replayed from the engine's report", () => {
  // Two Harm's Way ("The next 2 damage that a source of your choice would deal to you and/or
  // permanents you control this turn is dealt to any target instead.") send Child of Night's
  // and Daybreak Chaplain's unblocked hits at each other. The combat resolver reports both
  // redirected hits, then the two separate lifelink gains (CR 702.15e), in that order.
  const CHILD_OF_NIGHT = 11;
  const DAYBREAK_CHAPLAIN = 12;

  afterEach(() => {
    cleanup();
    useAnimationStore.getState().clearQueue();
    useGameStore.getState().reset();
  });

  function replay(seats: number[], sides: number[][], childSeat: number, chaplainSeat: number) {
    const state = gameStateFactory.withPlayers(...seats).build({
      derived: { shared_life: sides.map((members) => ({ members, current: 20, starting: 20 })) },
    });
    useGameStore.setState({ gameState: state, engineCommitEpoch: 1 });
    const hit = (source: number, target: number, amount: number): GameEvent =>
      ({ type: "DamageDealt", data: { source_id: source, target: { Object: target }, amount, is_combat: true } });
    const gain = (source: number, seat: number, amount: number, total: number): GameEvent =>
      ({ type: "LifeChanged", data: { player_id: seat, amount, new_total: { total }, damage_source: source } });
    const steps = normalizeEvents([
      hit(CHILD_OF_NIGHT, DAYBREAK_CHAPLAIN, 2),
      hit(DAYBREAK_CHAPLAIN, CHILD_OF_NIGHT, 1),
      gain(CHILD_OF_NIGHT, childSeat, 2, 22),
      gain(DAYBREAK_CHAPLAIN, chaplainSeat, 1, childSeat === chaplainSeat || sides.some((side) => side.includes(chaplainSeat) && side.includes(childSeat)) ? 23 : 21),
    ], { preEventState: state });
    // Reach-guard: one exchange step holding both hits, then the gains in report order.
    expect(steps).toHaveLength(1);
    const { effects } = steps[0];
    expect(effects.map(({ event }) => event.type)).toEqual(["DamageDealt", "DamageDealt", "LifeChanged", "LifeChanged"]);

    const calls: string[] = [];
    const published: Array<[number, number | undefined]> = [];
    const unsubscribe = useAnimationStore.subscribe((now, previous) => {
      if (now.displayedLife === previous.displayedLife) return;
      for (const [seat, reading] of now.displayedLife!.totals) {
        if (previous.displayedLife?.totals.get(seat) !== reading) published.push([seat, reading.total]);
      }
    });
    const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    const context: ChoreographyContext = {
      stepEffects: effects, owningStepMs: 900, snapshotSeq: 1, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: recordingClassic(calls, () => boardObjectElement()),
      cardVfx: createCardVfxPresenter(() => null),
    };
    slams.impact = null;
    for (const effect of effects) presentEffect(effect, context);
    // Nothing is published before the delayed lead's slam lands.
    expect(published).toEqual([]);
    const impact = slams.impact as (() => void) | null;
    expect(impact).not.toBeNull();
    act(() => { impact!(); });
    unsubscribe();
    sfx.mockRestore();
    return { published, calls };
  }

  it("two seats: one seat's two gains of one exchange publish once each, in order, and show one +3", () => {
    const { published, calls } = replay([0, 1], [], 0, 0);

    expect(published).toEqual([[0, 22], [0, 23]]);
    // Both halves land at one impact, so the seat's gains are one run: one summed number.
    expect(calls.filter((call) => call.startsWith("float:") && call.endsWith("#22c55e"))).toEqual([
      "float:3:#22c55e",
    ]);
  });

  it("two seats: gains of different seats in one exchange keep separate numbers", () => {
    const { published, calls } = replay([0, 1], [], 0, 1);

    expect([...published].sort()).toEqual([[0, 22], [1, 21]]);
    expect(calls.filter((call) => call.startsWith("float:") && call.endsWith("#22c55e")).sort()).toEqual([
      "float:1:#22c55e",
      "float:2:#22c55e",
    ]);
  });

  it("four seats, one shared side: the side's two gains are published once each, in the engine's order", () => {
    const { published } = replay([0, 1, 2, 3], [[0, 1], [2, 3]], 0, 1);

    expect(published).toEqual([[0, 22], [1, 22], [0, 23], [1, 23]]);
  });

  it("four seats, independent pools: neither gain waits for the other's, and each is published once", () => {
    // Seat 0 and seat 2 share no side, so the later gain (seat 2) lands with its own hit, ahead
    // of seat 0's, and the HUD accepts both: their readings are different pools.
    const { published } = replay([0, 1, 2, 3], [], 0, 2);

    expect(published).toEqual([[2, 21], [0, 22]]);
  });
});

describe("minimal combat presentation", () => {
  it("keeps the immediate number without a swing, knockback or vignette", () => {
    const calls: string[] = [];
    const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => { calls.push("sound"); });
    try {
      presentEffect(slamAtPlayer, {
        stepEffects: [slamAtPlayer], owningStepMs: 900, snapshotSeq: 1,
        pace: 1, vfxQuality: "minimal", reduceMotion: false,
        classic: recordingClassic(calls, boardObjectElement),
        cardVfx: createCardVfxPresenter(() => null),
      });
      expect(calls).toEqual(["sound", "float:-3:#ef4444"]);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      sfx.mockRestore();
    }
  });
});
