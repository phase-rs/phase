import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { act, createElement } from "react";

import type { GameEvent, GameObject, GameState, ReportedLife } from "../../../adapter/types.ts";
import { COMBAT_STRIKE_BANDS } from "../../combatStrike.ts";
import { applyCardSlam } from "../../../components/animation/CardSlamAnimation.tsx";
import { audioManager } from "../../../audio/AudioManager.ts";
import type { CardVfxLayerHandle } from "../../../components/animation/cardVfx/CardVfxLayer.tsx";
import type { CardVfxSpec } from "../../../components/animation/cardVfx/cardVfxSpecs.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { capturePositionSnapshot } from "../../../components/animation/cardVfx/cardAnchors.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildManaPaymentWaitingFor, buildPendingCast, buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { batch, stepsOf } from "../../../test/preventedDamageBatches.ts";
import { type AnimationEvent, type StepEffect } from "../../types.ts";
import type { BatchTiming } from "../../batchTiming.ts";
import { FLIGHT_BATCH_MAX, FLIGHT_STAGGER_MS } from "../../../components/animation/cardVfx/cardFlightSpecs.ts";
import { createCardVfxPresenter } from "../../presenters/cardVfx.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../presenters/types.ts";
import { presentEffect } from "../index.ts";
import { stepLandings } from "../../stepLandings.ts";
import { clearCardLandings, takeCardLanding } from "../../cardLanding.ts";
import { cancelPresentationTails } from "../../presentationTail.ts";
import { rememberReleaseFromElement } from "../../releaseOrigin.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import { formatLifeReadout, useDisplayedLife } from "../../../hooks/useDisplayedLife.ts";
import { usePreventionCues } from "../../preventionCues.ts";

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

/** A dragged card's painted face at the pointer's release point. */
function releasedElement(): HTMLElement {
  const released = document.createElement("div");
  released.getBoundingClientRect = () => new DOMRect(125, 230, 80, 112);
  Object.defineProperty(released, "offsetWidth", { value: 80 });
  Object.defineProperty(released, "offsetHeight", { value: 112 });
  document.body.appendChild(released);
  onTestFinished(() => released.remove());
  return released;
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
    spawnCastArc: (_snapshot, mode) => calls.push(`castArc:${mode}`),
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

/** A hit whose damage was all prevented, as CR 615 leaves it to play. */
function preventedHit(hit: StepEffect, prevented: number): StepEffect {
  if (hit.event.type !== "DamageDealt") throw new Error("expected a DamageDealt hit");
  return { ...hit, event: { ...hit.event, data: { ...hit.event.data, amount: 0 } }, prevented: [prevented] };
}

const flurry = effectFor({
  type: "GroupedDamageFlurry",
  data: { player_id: 1, source_ids: [X], total_damage: 9, hit_count: 3 },
});

type ShockScenario = "shock_heal" | "shock_mending_hands";

/** Shock with Heal or Mending Hands, on the stack above the scenario's other cards. */
function fixtureState(scenario: ShockScenario): GameState {
  const { cards } = batch(scenario);
  const shockCard = buildGameObject({
    id: 1,
    name: "Shock",
    zone: "Stack",
    display_visible_to_viewer: true,
    color: ["Red"],
    card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  });
  const others = Object.entries(cards)
    .filter(([id]) => id !== "1")
    .map(([id, name]) => buildGameObject({ id: Number(id), name, display_visible_to_viewer: true }));
  return buildGameState({
    objects: buildObjectMap(shockCard, ...others),
    stack: [buildStackEntry({ id: 1, source_id: 1 })],
  });
}

/** The DamageDealt effect the fixture's events normalize to. */
function fixtureHitEffect(scenario: ShockScenario): StepEffect {
  const effect = normalizeEvents(batch(scenario).responses[0]!.events)
    .flatMap((step) => step.effects)
    .find(({ event }) => event.type === "DamageDealt");
  if (!effect) throw new Error(`no DamageDealt effect in ${scenario}`);
  return effect;
}

const damageSource = buildGameObject({
  id: X,
  name: "Hill Giant",
  zone: "Battlefield",
  display_visible_to_viewer: true,
  power: 3,
  toughness: 3,
  base_power: 3,
  base_toughness: 3,
  controller: 0,
  card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
});
const damageTarget = buildGameObject({
  id: Y,
  name: "War Mammoth",
  zone: "Battlefield",
  display_visible_to_viewer: true,
  power: 3,
  toughness: 3,
  base_power: 3,
  base_toughness: 3,
  controller: 1,
  card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
});
const lightningBolt = buildGameObject({
  id: X,
  name: "Lightning Bolt",
  zone: "Stack",
  display_visible_to_viewer: true,
  color: ["Red"],
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
});
const shock = buildGameObject({
  id: X,
  name: "Shock",
  zone: "Stack",
  display_visible_to_viewer: true,
  color: ["Red"],
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
});
const damageDealt = effectFor({
  type: "DamageDealt",
  data: { source_id: X, target: { Object: Y }, amount: 3, is_combat: false },
});
// Shock's 2 damage on a creature; the fixture covers the player.
const shockAtCreature = effectFor({
  type: "DamageDealt",
  data: { source_id: X, target: { Object: Y }, amount: 2, is_combat: false },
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
          objects: buildObjectMap(lightningBolt, damageTarget),
          stack: [buildStackEntry({ id: X, source_id: X })],
        }),
        gameState(damageTarget),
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
    specKinds: [],
    none: ["castArc:cast"],
    accept: ["castArc:cast"],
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
    specKinds: [],
    none: [],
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
  clearCardLandings();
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

  it("presents a fully prevented damage cause on a player as one caught strike and only its shield", () => {
    // Shock with Mending Hands, from the engine's legal actions: full prevention leaves only the shield.
    seed(fixtureState("shock_mending_hands"), gameState());
    usePreventionCues.setState({ cues: [] });

    const { calls, specs } = run(fixtureHitEffect("shock_mending_hands"), "accept");

    expect(specs).toHaveLength(1);
    expect(specs[0]).toMatchObject({ kind: "damage", amount: 2, caught: true });
    expect(calls).toEqual([]);
    expect(usePreventionCues.getState().cues.map(({ amount, froms }) => [amount, froms.length])).toEqual([[2, 0]]);
  });

  it("presents a fully prevented damage cause on a creature as one caught strike and only its shield", () => {
    // The fixture covers the player; Shock deals 2.
    seed(
      buildGameState({
        objects: buildObjectMap(shock, damageTarget),
        stack: [buildStackEntry({ id: X, source_id: X })],
      }),
      gameState(damageTarget),
    );
    usePreventionCues.setState({ cues: [] });

    const { calls, specs } = run(preventedHit(shockAtCreature, 2), "accept");

    expect(specs).toHaveLength(1);
    expect(specs[0]).toMatchObject({ kind: "damage", amount: 2, caught: true });
    expect(calls).toEqual([]);
    expect(usePreventionCues.getState().cues.map(({ amount, froms }) => [amount, froms.length])).toEqual([[2, 0]]);
  });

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

// CR 708.5: a player may look at a face-down permanent they control, so their
// own state carries its real name. The board still shows its back.
describe("a hit on a face-down permanent that stays on the battlefield", () => {
  const faceDown = (params: Partial<GameObject> = {}): GameObject => ({
    ...damageTarget, name: "Coral Trickster", face_down: true, controller: 0, ...params,
  });
  const faceUp = (params: Partial<GameObject> = {}): GameObject => faceDown({ face_down: false, ...params });
  const knockbackFace = (pre: GameObject, hit: StepEffect, post = pre) => {
    // The 3-damage noncombat hit is Lightning Bolt; the fixture covers the player.
    const source = hit.event.type === "DamageDealt" && !hit.event.data.is_combat ? lightningBolt : damageSource;
    seed(gameState(source, pre), gameState(source, post));
    const { specs } = run(hit, "accept", { cardElement: boardObjectElement });
    const knockback = specs.find((spec) => spec.kind === "knockback");
    if (!knockback) throw new Error("the hit offered no knockback");
    return knockback.face;
  };

  describe.each([["combat", slamAtCreature], ["noncombat", damageDealt]])("%s", (_kind, hit) => {
    it("offers no face for a face-down creature its controller may look at", () => {
      expect(knockbackFace(faceDown(), hit)).toBeNull();
    });

    it("offers no face for a face-down creature its viewer has stolen", () => {
      expect(knockbackFace(faceDown({ owner: 1, controller: 0 }), hit)).toBeNull();
    });

    it("keeps the art of a face-up creature", () => {
      expect(knockbackFace(faceUp(), hit)).toMatchObject({ cardName: "Coral Trickster" });
    });

    it("follows the board when the same update turns the creature over", () => {
      expect(knockbackFace(faceDown(), hit, faceUp())).toBeNull();
      expect(knockbackFace(faceUp(), hit, faceDown())).toMatchObject({ cardName: "Coral Trickster" });
    });

    it("lands once in the Classic style, which draws no face and rocks no card", () => {
      const source = hit.event.type === "DamageDealt" && !hit.event.data.is_combat ? lightningBolt : damageSource;
      seed(gameState(source, faceDown()), gameState(source, faceDown()));
      const { calls, knockbacks } = run(hit, "none", { cardElement: boardObjectElement });
      expect(calls.filter((call) => call.startsWith("landDamageHit:"))).toEqual(["landDamageHit:3:false"]);
      expect(knockbacks).toBe(0);
    });
  });
});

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

  describe("whose damage was prevented", () => {
    const shields = () => usePreventionCues.getState().cues.map(({ amount, froms }) => [amount, froms.length]);
    const played = (name: string, wanted: (effect: StepEffect) => boolean): StepEffect => {
      const effect = stepsOf(name).flat().flatMap(({ effects }) => effects).find(wanted);
      if (!effect) throw new Error(`no such effect in ${name}`);
      return effect;
    };
    beforeEach(() => usePreventionCues.setState({ cues: [] }));

    it("hurts as usual with what got through, and shields the rest", () => {
      const { calls } = present(() => boardObjectElement(), [
        played("knight_then_wurm", ({ event }) => event.type === "DamageDealt" && event.data.amount === 2),
      ]);
      slams.impact!();
      expect(shields()).toEqual([[4, 0]]);
      expect(calls).toEqual(["particles.playerDamage", "landDamageHit:2:true"]);
    });

    it("shields at once, with a streak, a spell that nothing shows on its way", () => {
      const { calls } = present(() => null, [fixtureHitEffect("shock_mending_hands")]);
      expect(shields()).toEqual([[2, 1]]);
      expect(calls).toEqual([]);
    });

    it("lands a prevented swarm as one shield", () => {
      const { calls, specs } = run(played("fog_swarm", ({ event }) => event.type === "GroupedDamageFlurry"), "accept");
      expect(shields()).toEqual([[12, 0]]);
      expect([calls, specs]).toEqual([["particles.damageFlurry"], []]);
    });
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

// Without a bolt (no card effects, or they decline) a spell's hit must not lift its card off the stack, in either style.
describe.each([["without card effects", "none"], ["when the card effects decline", "decline"]] as const)(
  "a spell's hit %s",
  (_name, mode) => {
    beforeEach(() => usePreferencesStore.setState({ cardAnimationStyle: "webgl" }));

    const onStack = (id = X) => {
      const card = document.createElement("div");
      card.setAttribute("data-stack-entry", String(id));
      return card;
    };
    const hit = (target: { Object: number } | { Player: number }) => effectFor({
      type: "DamageDealt",
      data: { source_id: X, target, amount: 2, is_combat: false },
    });
    const targets = [
      ["a creature", { Object: Y }, "landDamageHit:2:false", "particles.slamImpact"],
      ["a second creature", { Object: TOKEN }, "landDamageHit:2:false", "particles.slamImpact"],
      ["a player", { Player: 1 }, "landDamageHit:2:true", "particles.playerDamage"],
    ] as const;
    // Shock is the instant on the stack; the other objects are its battlefield targets.
    const casting = (...objects: GameObject[]) => seed(
      buildGameState({ objects: buildObjectMap(shock, ...objects), stack: [buildStackEntry({ id: X, source_id: X })] }),
      gameState(...objects),
    );

    it.each(targets)("leaves the card on the stack and still lands on %s", (_target, target, landed, burst) => {
      casting(damageTarget, boardObject(TOKEN));
      vi.mocked(applyCardSlam).mockClear();

      const { calls, specs, knockbacks } = run(hit(target), mode, { cardElement: (id) => (id === X ? onStack() : boardObjectElement()) });

      expect(applyCardSlam).not.toHaveBeenCalled();
      // One burst and one number. Only with a layer does a struck creature rock back.
      expect(calls.filter((call) => !call.startsWith("sfx:"))).toEqual([burst, landed]);
      expect(knockbacks).toBe(mode === "decline" && "Object" in target ? 1 : 0);
      expect(specs.map((spec) => spec.kind)).toEqual(
        mode === "none" ? [] : "Object" in target ? ["damage", "blow", "knockback"] : ["damage", "blow"],
      );
    });

    it.each(targets)("lands on the swing's beat on %s", (_target, target, landed) => {
      casting(damageTarget, boardObject(TOKEN));
      vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
      const calls: string[] = [];
      const delays: number[] = [];
      const classic: ClassicPresenter = {
        ...recordingClassic(calls, (id) => (id === X ? onStack() : boardObjectElement())),
        scheduleStepTimeout: (callback, delay) => {
          delays.push(delay);
          setTimeout(callback, delay);
        },
      };
      const effect = hit(target);

      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 500, snapshotSeq: 1, pace: 1, vfxQuality: "full",
        reduceMotion: false, classic, cardVfx: createCardVfxPresenter(() => (mode === "none" ? null : layerFor(mode).handle)),
      });

      expect(delays).toEqual([200]);
      expect(calls).not.toContain(landed);
      vi.advanceTimersByTime(200);
      expect(calls).toContain(landed);
    });

    // The fixture covers the player; creature hits stay hand-made, with Shock as their source.
    it.each(targets.filter(([, target]) => "Object" in target).flatMap(([name, target, , burst]) => [
      { name, target, dealt: 0, how: "all", hurt: [] },
      { name, target, dealt: 1, how: "part", hurt: [burst, "landDamageHit:1:false"] },
    ]))("leaves the card on the stack when $how of the damage to $name is prevented, with the shield on the beat", ({ target, dealt, hurt }) => {
      casting(damageTarget, boardObject(TOKEN));
      vi.mocked(applyCardSlam).mockClear();
      usePreventionCues.setState({ cues: [] });
      vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
      const calls: string[] = [];
      const layer = layerFor("decline");
      const event = hit(target);
      if (event.event.type !== "DamageDealt") throw new Error("expected a hit");
      const effect: StepEffect = { ...event, event: { ...event.event, data: { ...event.event.data, amount: dealt } }, prevented: [2 - dealt] };

      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 500, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recordingClassic(calls, (id) => (id === X ? onStack() : boardObjectElement())),
          scheduleStepTimeout: (callback, delay) => { setTimeout(callback, delay); },
        },
        cardVfx: createCardVfxPresenter(() => (mode === "none" ? null : layer.handle)),
      });

      vi.advanceTimersByTime(199);
      expect([usePreventionCues.getState().cues, calls]).toEqual([[], []]);
      vi.advanceTimersByTime(1);
      // One shield, with no streak: the card it comes from is in sight.
      expect(usePreventionCues.getState().cues.map(({ amount, froms }) => [amount, froms.length])).toEqual([[2 - dealt, 0]]);
      expect(calls).toEqual(hurt);
      expect(applyCardSlam).not.toHaveBeenCalled();
      if (dealt === 0) expect(layer.specs.map((spec) => spec.kind)).not.toContain("blow");
    });

    // Shock with Heal (partial) and Mending Hands (full), from the engine's legal actions.
    it.each([
      { scenario: "shock_mending_hands", how: "all", dealt: 0, shield: 2, hurt: [] },
      { scenario: "shock_heal", how: "part", dealt: 1, shield: 1, hurt: ["particles.playerDamage", "landDamageHit:1:true"] },
    ] as const)("leaves the card on the stack when $how of the damage to a player is prevented, with the shield on the beat", ({ scenario, dealt, shield, hurt }) => {
      seed(fixtureState(scenario), gameState());
      vi.mocked(applyCardSlam).mockClear();
      usePreventionCues.setState({ cues: [] });
      vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
      const calls: string[] = [];
      const layer = layerFor("decline");
      const effect = fixtureHitEffect(scenario);

      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 500, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
        classic: {
          ...recordingClassic(calls, (id) => (id === 1 ? onStack(1) : boardObjectElement())),
          scheduleStepTimeout: (callback, delay) => { setTimeout(callback, delay); },
        },
        cardVfx: createCardVfxPresenter(() => (mode === "none" ? null : layer.handle)),
      });

      vi.advanceTimersByTime(199);
      expect([usePreventionCues.getState().cues, calls]).toEqual([[], []]);
      vi.advanceTimersByTime(1);
      // One shield, with no streak: the card it comes from is in sight.
      expect(usePreventionCues.getState().cues.map(({ amount, froms }) => [amount, froms.length])).toEqual([[shield, 0]]);
      expect(calls).toEqual([...hurt]);
      expect(applyCardSlam).not.toHaveBeenCalled();
      if (dealt === 0) expect(layer.specs.map((spec) => spec.kind)).not.toContain("blow");
      expect(effect.event).toMatchObject({ type: "DamageDealt", data: { amount: dealt, is_combat: false } });
    });

    // Phones default to the Classic style, which draws no card effects of its own.
    it.each(targets)("leaves the stack card in place under Classic too, at %s", (_target, target, landed, burst) => {
      usePreferencesStore.setState({ cardAnimationStyle: "classic" });
      casting(damageTarget, boardObject(TOKEN));
      vi.mocked(applyCardSlam).mockClear();

      const { calls } = run(hit(target), mode, { cardElement: (id) => (id === X ? onStack() : boardObjectElement()) });

      expect(applyCardSlam).not.toHaveBeenCalled();
      expect(calls.filter((call) => !call.startsWith("sfx:"))).toEqual([burst, landed]);
    });

    it.each(targets)("still swings a source on the battlefield at %s", (_target, target, landed) => {
      casting(damageTarget, boardObject(TOKEN));
      vi.mocked(applyCardSlam).mockClear();

      const { calls } = run(hit(target), mode, { cardElement: boardObjectElement });

      expect(applyCardSlam).toHaveBeenCalledTimes(1);
      expect(calls).toContain(landed);
    });
  },
);

// The layer can take the blow while the damage strike itself is not drawn, as when a card's picture is missing.
it.each([
  ["a creature", { Object: Y }, ["damage", "blow", "knockback"], "landDamageHit:2:false"],
  ["a player", { Player: 1 }, ["damage", "blow"], "landDamageHit:2:true"],
] as const)("hands a stack card's blow on %s to the layer, on the swing's beat", (_target, target, kinds, landed) => {
  usePreferencesStore.setState({ cardAnimationStyle: "webgl" });
  seed(
    buildGameState({ objects: buildObjectMap(shock, damageTarget), stack: [buildStackEntry({ id: X, source_id: X })] }),
    gameState(damageTarget),
  );
  const card = document.createElement("div");
  card.setAttribute("data-stack-entry", String(X));
  const calls: string[] = [];
  const specs: CardVfxSpec[] = [];
  const effect = effectFor({ type: "DamageDealt", data: { source_id: X, target, amount: 2, is_combat: false } });
  presentEffect(effect, {
    stepEffects: [effect], owningStepMs: 500, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
    classic: recordingClassic(calls, (id) => (id === X ? card : boardObjectElement())),
    cardVfx: createCardVfxPresenter(() => ({
      present: (spec, classic) => {
        specs.push(spec);
        if (spec.kind === "damage") classic();
      },
    })),
  });
  vi.runAllTimers();

  expect(specs.map((spec) => spec.kind)).toEqual(kinds);
  for (const spec of specs.slice(1)) expect(spec).toMatchObject({ impactDelayMs: 200 });
  // The layer draws the burst, so the Classic one stays out.
  expect(calls.filter((call) => !call.startsWith("sfx:"))).toEqual([landed]);
});

it("bursts on the life total itself when no card flies to it", () => {
  const plate = document.createElement("div");
  plate.setAttribute("data-player-hud", "1");
  plate.getBoundingClientRect = () => new DOMRect(400, 500, 120, 40);
  // A surface counts as on screen only with a width.
  Object.defineProperty(plate, "offsetWidth", { value: 120 });
  document.body.appendChild(plate);
  const style = usePreferencesStore.getState().cardAnimationStyle;
  onTestFinished(() => { usePreferencesStore.setState({ cardAnimationStyle: style }); });
  const burstAt = (style: "webgl" | "classic", from: "stack" | "battlefield") => {
    usePreferencesStore.setState({ cardAnimationStyle: style });
    seed(gameState(shock), gameState());
    const card = document.createElement("div");
    if (from === "stack") card.setAttribute("data-stack-entry", String(X));
    // Away from the life total, so a burst left at the card shows.
    card.getBoundingClientRect = () => new DOMRect(10, 600, 60, 84);
    const at: number[][] = [];
    const recorder = recordingClassic([], () => card);
    const classic: ClassicPresenter = {
      ...recorder,
      particles: { ...recorder.particles, playerDamage: (x, y) => { at.push([x, y]); } },
    };
    slams.impact = null;
    const effect = effectFor({ type: "DamageDealt", data: { source_id: X, target: { Player: 1 }, amount: 2, is_combat: false } });
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 500, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
      classic, cardVfx: createCardVfxPresenter(() => null),
    });
    (slams.impact as (() => void) | null)?.();
    vi.runAllTimers();
    return at;
  };

  expect(burstAt("webgl", "stack")).toEqual([[200, 220]]);
  expect(burstAt("classic", "stack")).toEqual([[200, 220]]);
  // A card that does swing stops short of the total, and bursts where it stops.
  const swung = burstAt("classic", "battlefield");
  expect(swung).toHaveLength(1);
  expect(swung).not.toEqual([[200, 220]]);
});

describe("commit-owned spell landing", () => {
  const positionsFor = (preEventState: GameState, postEventState: GameState) =>
    ({ preEventState, postEventState, positions: capturePositionSnapshot() });

  it.each(["Graveyard", "Exile", "Library"] as const)("keeps the ordinary %s presentation for an unstamped arrival", (from) => {
    const before = boardObject(X, from);
    const pre = gameState(before);
    const post = gameState({ ...before, zone: "Battlefield", incarnation: 2 });
    seed(pre, post);
    releasedElement().setAttribute(`data-${from.toLowerCase()}-pile`, "0");
    const [step] = normalizeEvents([{ type: "ZoneChanged", data: { object_id: X, from, to: "Battlefield" } }],
      positionsFor(pre, post));
    const [effect] = step.effects;
    expect(effect.pileArrival).toBeUndefined();
    const { calls, specs } = run(effect, "decline");
    expect(specs).toMatchObject([{ kind: "flight", route: { from, to: "Battlefield" } }]);
    expect(calls).toContain("reveal");
  });

  it.each([false, true])("respects pre-commit visibility on the ordinary face-down exile route (visible: %s)", (visible) => {
    const pre = gameState({ ...boardObject(X, "Exile"), face_down: true, display_visible_to_viewer: visible });
    const post = gameState({ ...boardObject(X), incarnation: 2 });
    seed(pre, post);
    releasedElement().dataset.exilePile = "0";
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Exile", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    expect(step.duration).toBe(400);
    const { calls, specs } = run(step.effects[0], "decline");
    const face = visible ? { cardName: "Llanowar Elves" } : null;
    expect(specs).toMatchObject([{
      kind: "flight", route: { from: "Exile", to: "Battlefield" }, startFace: face, endFace: face,
    }]);
    if (!visible) expect(JSON.stringify(specs)).not.toContain("Llanowar Elves");
    expect(calls).toContain("reveal");
  });

  it.each([
    { from: "Library", anchor: "data-library-pile", key: "0", visible: false },
    { from: "Library", anchor: "data-library-pile", key: "0", visible: true },
    { from: "Graveyard", anchor: "data-graveyard-pile", key: "0", visible: true },
    { from: "Exile", anchor: "data-exile-pile", key: "0", visible: true },
    { from: "Command", anchor: "data-command-card", key: String(X), visible: true },
  ] as const)("flies from $from captured before normalization only after the matching commit (visible: $visible)", ({ from, anchor, key, visible }) => {
    const prefs = usePreferencesStore.getState();
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", vfxQuality: "full", animationSpeedMultiplier: 1 });
    onTestFinished(() => { usePreferencesStore.setState(prefs); });
    const name = "Plains";
    const before = gameObjectFactory.land().withId(X).named(name).params({
      zone: from, incarnation: 1, display_visible_to_viewer: visible,
      printed_ref: { oracle_id: "bc71ebf6-2056-41f7-be35-b2e5c34afa99", face_name: name },
    }).build();
    const after: GameObject = {
      ...before, zone: "Battlefield", incarnation: 2, display_visible_to_viewer: true,
      ...(from === "Command" && { played_from_zone: from }),
    };
    const pre = gameState(before);
    const post = gameState(after);
    seed(pre, post);
    const pile = releasedElement();
    pile.setAttribute(anchor, key);
    // No standalone card surface (a buried graveyard card or searched library card).
    if (from === "Graveyard") pile.dataset.groupedIds = String(Y);
    const captured = positionsFor(pre, post);
    if (from === "Exile") pile.remove();
    if (from === "Graveyard") pile.getBoundingClientRect = () => new DOMRect(220, 100, 80, 112);
    const event = { type: "ZoneChanged", data: {
      object_id: X, from, to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], captured);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const layer = layerFor("accept");
    const calls: string[] = [];
    const context: ChoreographyContext = {
      stepEffects: step.effects, owningStepMs: step.duration, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic(calls), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => layer.handle),
    };
    presentEffect(step.effects[0], context);
    expect(calls).toEqual([]);
    expect(layer.specs).toEqual([]);
    expect(spawnCastArc).not.toHaveBeenCalled();
    const surface = document.createElement("div");
    surface.dataset.permanentCard = String(X);
    surface.dataset.objectIncarnation = String(after.incarnation);
    onTestFinished(() => surface.remove());
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    document.body.appendChild(surface);
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    const [startFace, mode, , board] = spawnCastArc.mock.calls[0];
    expect(mode).toBe("resolve-permanent");
    if (!visible) expect(startFace).toBeNull();
    else expect(startFace?.cardName).toBe(name);
    expect(board.endFace?.cardName).toBe(name);
    expect(board.from).toMatchObject({ x: 165, y: 286 });
    expect(board.aim()).toMatchObject({ x: 361.5, y: 224 });
  });

  it.each(["innerWidth", "innerHeight", "non-empty pile", "opponent switch"] as const)("flies from the pre-update position of a vanished graveyard (%s)", (reason) => {
    const { focusedOpponent, setFocusedOpponent } = useUiStore.getState();
    setFocusedOpponent(1);
    onTestFinished(() => { setFocusedOpponent(focusedOpponent); vi.unstubAllGlobals(); });
    const table = gameStateFactory.withPlayers(0, 1, 2);
    const remaining = reason === "non-empty pile" ? [{ ...boardObject(Y, "Graveyard"), owner: 1 }] : [];
    const pre = table.withObjects({ ...boardObject(X, "Graveyard"), owner: 1 }, ...remaining).build();
    const post = table.withObjects({ ...boardObject(X), owner: 1, incarnation: 2 }, ...remaining).build();
    seed(pre, post);
    const pile = releasedElement();
    pile.dataset.graveyardPile = "1";
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    expect(step.effects[0].pileArrival).toBeDefined();
    if (reason === "innerWidth" || reason === "innerHeight") vi.stubGlobal(reason, window[reason] + 100);
    if (reason === "opponent switch") setFocusedOpponent(2);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(step.effects[0], {
      stepEffects: step.effects, owningStepMs: step.duration, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    pile.remove();
    const surface = releasedElement();
    surface.dataset.permanentCard = String(X);
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 80, 112);
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    expect(spawnCastArc.mock.calls[0][3].from).toMatchObject({ x: 165, y: 286 });
  });

  it("lands a Plains manifested by Soul Summons without borrowing art", () => {
    const prefs = usePreferencesStore.getState();
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", vfxQuality: "full", animationSpeedMultiplier: 1 });
    onTestFinished(() => { usePreferencesStore.setState(prefs); });
    const printedRef = { oracle_id: "bc71ebf6-2056-41f7-be35-b2e5c34afa99", face_name: "Plains" };
    const card = gameObjectFactory.land().withId(X).named("Plains").params({
      display_visible_to_viewer: true, printed_ref: printedRef,
    });
    const pre = gameState(card.params({ zone: "Library", incarnation: 1 }).build());
    // Seat 0 controls and views its own manifested card: the printed identity
    // stays visible while the public 2/2 face-down rules body is what renders.
    const manifested = gameObjectFactory.withId(X).named("Plains").creature(2, 2).onBattlefield()
      .params({
        incarnation: 2, face_down: true, face_down_cause: "Manifest", display_visible_to_viewer: true,
        printed_ref: printedRef, card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
        mana_cost: { type: "NoCost" }, color: [], base_color: [], keywords: [], base_keywords: [], abilities: [],
      }).build();
    const post = gameState(manifested);
    seed(pre, post);
    const pile = releasedElement();
    pile.dataset.libraryPile = "0";
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(step.effects[0], {
      stepEffects: step.effects, owningStepMs: step.duration, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const surface = releasedElement();
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 80, 112);
    surface.dataset.permanentCard = String(X);
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    expect(spawnCastArc).toHaveBeenCalledTimes(1);
    const [startFace, , , board] = spawnCastArc.mock.calls[0];
    expect(startFace).toBeNull();
    expect(board.endFace).toBeNull();
    expect(board.from).toMatchObject({ x: 165, y: 286 });
    expect(board.aim()).toMatchObject({ x: 370, y: 236 });
    expect(board.artAim).toBeUndefined();
  });

  it("shows a printed double-faced card's front departure and back arrival without offering an art close", () => {
    const prefs = usePreferencesStore.getState();
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", vfxQuality: "full", animationSpeedMultiplier: 1 });
    onTestFinished(() => { usePreferencesStore.setState(prefs); });
    // CR 712.11a (2026-11-06): Ojer Axonil, Deepest Might // Temple of Power is a
    // transforming double-faced card returning from the graveyard on its back face.
    const ORACLE = "d3b7b541-6f05-46c1-8031-c848c4bd4635";
    const frontName = "Ojer Axonil, Deepest Might";
    const backName = "Temple of Power";
    const front = gameObjectFactory.withId(X).named(frontName).legendary().creature(4, 4).colored("Red").params({
      display_visible_to_viewer: true, printed_ref: { oracle_id: ORACLE, face_name: frontName },
    }).build();
    const back = gameObjectFactory.withId(X).named(backName).land().params({
      display_visible_to_viewer: true, printed_ref: { oracle_id: ORACLE, face_name: backName },
    }).build();
    // The engine stores the face turned away in `back_face`.
    const storedFace = (card: GameObject): NonNullable<GameObject["back_face"]> => ({
      name: card.name, power: card.power, toughness: card.toughness, card_types: card.card_types,
      mana_cost: card.mana_cost, keywords: card.keywords, abilities: card.abilities, color: card.color,
      printed_ref: card.printed_ref, layout_kind: "Transform",
    });
    const pre = gameState({
      ...front, zone: "Graveyard", entered_battlefield_turn: null, incarnation: 1, back_face: storedFace(back),
    });
    const post = gameState({
      ...back, zone: "Battlefield", incarnation: 2, tapped: true, transformed: true, back_face: storedFace(front),
    });
    seed(pre, post);
    const pile = releasedElement();
    pile.dataset.graveyardPile = "0";
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    expect(step.effects[0].pileArrival).toBeDefined();
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(step.effects[0], {
      stepEffects: step.effects, owningStepMs: step.duration, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const surface = releasedElement();
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 80, 112);
    surface.dataset.permanentCard = String(X);
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    expect(spawnCastArc).toHaveBeenCalledTimes(1);
    const [startFace, mode, , board] = spawnCastArc.mock.calls[0];
    expect(mode).toBe("resolve-permanent");
    expect(startFace).toMatchObject({
      cardName: frontName, faceName: frontName, oracleId: ORACLE, faceIndex: 0,
    });
    expect(board.endFace).toMatchObject({
      cardName: backName, faceName: backName, oracleId: ORACLE, faceIndex: 1,
    });
    expect(board.from).toMatchObject({ x: 165, y: 286 });
    expect(board.aim()).toMatchObject({ x: 370, y: 236 });
    expect(board.artAim).toBeUndefined();
  });

  it("keeps the ordinary reveal when Animate Dead attaches to the returning Grizzly Bears", () => {
    const bears = gameObjectFactory.withId(X).named("Grizzly Bears").creature(2, 2).params({ display_visible_to_viewer: true });
    const aura = gameObjectFactory.withId(Y).named("Animate Dead").enchantment().onBattlefield().build();
    const pre = gameState(bears.inGraveyard().params({ incarnation: 1 }).build(), aura);
    const post = gameState(
      bears.onBattlefield().params({ incarnation: 2, attachments: [Y] }).build(),
      { ...aura, attached_to: { type: "Object", data: X } },
    );
    seed(pre, post);
    releasedElement().dataset.graveyardPile = "0";
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    const [effect] = step.effects;
    expect(effect.pileArrival).toBeUndefined();
    expect(effect.duration).toBe(400);
    const { calls, specs } = run(effect, "decline");
    expect(specs).toMatchObject([{ kind: "flight", route: { from: "Graveyard", to: "Battlefield" } }]);
    expect(calls).toContain("reveal");
  });

  it.each([
    "no pile", "off-screen pile", "hidden pile", "clipped pile", "stale incarnation", "object attachment",
    "player attachment", "blink", "Living Death", "Esper Origins",
  ] as const)("keeps the ordinary offer and reveal for a rejected pile arrival (%s)", (reason) => {
    const from = "Exile";
    const previous = reason === "blink" ? "Battlefield" : reason === "Living Death" ? "Graveyard" : reason === "Esper Origins" ? "Stack" : null;
    const pre = gameState(boardObject(X, previous ?? from));
    const post = gameState({ ...boardObject(X), incarnation: 3,
      ...(reason === "object attachment" && { attached_to: { type: "Object", data: Y } as const }),
      ...(reason === "player attachment" && { attached_to: { type: "Player", data: 0 } as const }),
    });
    seed(pre, post);
    if (reason !== "no pile") {
      const pile = releasedElement();
      pile.setAttribute(`data-${from.toLowerCase()}-pile`, "0");
      if (reason === "off-screen pile") pile.getBoundingClientRect = () => new DOMRect(-200, 230, 80, 112);
      if (reason === "hidden pile") pile.style.visibility = "hidden";
      if (reason === "clipped pile") {
        const port = releasedElement();
        port.dataset.boardScrollport = "";
        port.getBoundingClientRect = () => new DOMRect(0, 0, 100, 100);
        port.appendChild(pile);
      }
    }
    const event = { type: "ZoneChanged", data: {
      object_id: X, from, to: "Battlefield", record: { entered_incarnation: reason === "stale incarnation" ? 2 : 3 },
    } } as const;
    const departure = previous && ({ type: "ZoneChanged", data: { object_id: X, from: previous, to: from } } as const);
    const events: GameEvent[] = departure
      ? [departure, { type: "PhaseChanged", data: { phase: "PostCombatMain" } }, event]
      : [event];
    const effect = normalizeEvents(events, positionsFor(pre, post))
      .flatMap(({ effects }) => effects).find((effect) => effect.event === event)!;
    expect(effect.duration).toBe(400);
    const { calls, specs } = run(effect, "decline");
    expect(specs).toMatchObject([{ kind: "flight", route: { from, to: "Battlefield" } }]);
    expect(calls).toContain("reveal");
  });

  it.each(["Library", "absent"] as const)("rejects a lone Exile hop when the pre-action card was %s", (source) => {
    const pre = source === "absent" ? gameState() : gameState(boardObject(X, source));
    const post = gameState({ ...boardObject(X), incarnation: 3, face_down: true });
    seed(pre, post);
    releasedElement().dataset.exilePile = "0";
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Exile", to: "Battlefield", record: { entered_incarnation: 3 },
    } } as const;
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    expect(step.effects[0].pileArrival).toBeUndefined();
    expect(step.duration).toBe(400);
  });

  it("keeps the ordinary offer and reveal for a stamped pile arrival at Instant effect pacing", () => {
    const pre = gameState(boardObject(X, "Exile"));
    const post = gameState({ ...boardObject(X), incarnation: 2 });
    seed(pre, post);
    releasedElement().dataset.exilePile = "0";
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Exile", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], {
      ...positionsFor(pre, post), pacingMultipliers: { effects: 0, combat: 1, banners: 1 },
    });
    const { calls, specs } = run(step.effects[0], "decline");
    expect(specs).toMatchObject([{ kind: "flight", route: { from: "Exile", to: "Battlefield" } }]);
    expect(calls).toEqual(["reveal", "particles.summonBurst"]);
  });

  it.each([
    ["group", 1, false], ["summary", 2, false], ["summary", 1, true],
    ["summary after next commit", 1, false], ["group after next commit", 1, false], ["inline with drawer copy", 1, false],
    ["arriving representative", 1, false], ["arriving representative", 1, true],
    ["group with launcher and drawer", 1, false], ["summary with drawer", 1, false],
  ] as const)(
    "shows a shared pile arrival (%s) without flight, press or veil and keeps sibling slots (pace %s, reduced %s)", (kind, pace, reduceMotion) => {
    vi.useRealTimers();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    const ids = [40, 41, 42];
    const pre = gameState(...ids.map(id => boardObject(id, "Exile")));
    const post = gameState(...ids.map(id => ({ ...boardObject(id), incarnation: 2 })));
    seed(pre, post);
    const pile = releasedElement();
    pile.dataset.exilePile = "0";
    const events = ids.map((object_id): GameEvent => ({ type: "ZoneChanged", data: {
      object_id, from: "Exile", to: "Battlefield", record: { entered_incarnation: 2 },
    } }));
    const [{ effects: stepEffects }] = normalizeEvents(events, positionsFor(pre, post));
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const calls: string[] = [];
    const classic = recordingClassic(calls);
    const reveal = vi.spyOn(classic, "spawnReveal");
    for (const effect of stepEffects) presentEffect(effect, {
      stepEffects, owningStepMs: 0, snapshotSeq: 5, pace, vfxQuality: "full", reduceMotion,
      classic: { ...classic, spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    vi.advanceTimersByTime(200);
    const committedAt = performance.now();
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: events });
    if (kind.includes("drawer")) {
      const drawer = releasedElement();
      drawer.setAttribute("role", "dialog");
      drawer.dataset.battlefieldDrawer = "";
      const copy = releasedElement();
      copy.dataset.permanentCard = "41";
      copy.getBoundingClientRect = () => new DOMRect(500, 100, 80, 112);
      drawer.appendChild(copy);
    }
    const group = releasedElement();
    group.animate = vi.fn<HTMLElement["animate"]>();
    if (kind === "arriving representative" || kind === "inline with drawer copy") {
      group.dataset.permanentCard = "41";
      if (kind === "arriving representative") group.dataset.groupedIds = "41 43";
      takeCardLanding(41, 2, useGameStore.getState().gameSessionGeneration, 5, group);
      expect(group.animate).not.toHaveBeenCalled();
      expect(group.querySelectorAll("[data-arrival-flash]")).toHaveLength(reduceMotion ? 1 : 0);
    } else {
      if (kind.startsWith("summary")) group.dataset.creaturePileLauncher = "";
      else group.dataset.permanentCard = "43";
      group.dataset.groupedIds = "43 41";
      if (kind === "group with launcher and drawer") {
        const launcher = releasedElement();
        launcher.dataset.creaturePileLauncher = "";
        launcher.dataset.groupedIds = "43 41";
        launcher.getBoundingClientRect = () => new DOMRect(300, 100, 80, 112);
      }
    }
    for (const id of [40, 42]) {
      const tile = releasedElement();
      tile.dataset.permanentCard = String(id);
      if (id === 40) tile.dataset.groupedIds = String(id);
      takeCardLanding(id, 2, useGameStore.getState().gameSessionGeneration, 5, tile);
      if (reduceMotion) expect(tile.querySelector("[data-arrival-flash]")).not.toBeNull();
    }
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(41)).toBe(false);
    vi.advanceTimersByTime(159);
    if (kind.endsWith("after next commit")) {
      useGameStore.getState().commitEngineSnapshot({
        state: { ...post }, seq: 6, legalResult: buildLegalActionsResult(),
      });
    }
    vi.advanceTimersByTime(1);
    if (reduceMotion) {
      expect(calls).toEqual([]);
      expect(reveal).not.toHaveBeenCalled();
    } else {
      expect(calls).toEqual(["reveal", "particles.summonBurst"]);
      expect(reveal.mock.calls[0][0]).toEqual({ x: 165, y: 286 });
    }
    vi.advanceTimersByTime(160);
    expect(calls).toEqual(reduceMotion ? [] : ["reveal", "particles.summonBurst"]);
    expect(group.querySelectorAll("[data-arrival-flash]")).toHaveLength(reduceMotion ? 1 : 0);
    expect(spawnCastArc.mock.calls.map(([, , , board]) => [board.objectId, board.timing?.leaveAtMs]))
      .toEqual(reduceMotion ? [] : [[40, committedAt], [42, committedAt + 2 * FLIGHT_STAGGER_MS * pace]]);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(41)).toBe(false);
  });

  it("shares the twelve-flight budget and stagger across returns split by CounterAdded", () => {
    vi.useRealTimers();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    const cards = Array.from({ length: 13 }, (_, i) => boardObject(i + 40, "Graveyard"));
    const pre = gameState(...cards);
    const post = gameState(...cards.map((card): GameObject => ({ ...card, zone: "Battlefield", incarnation: 2 })));
    seed(pre, post);
    releasedElement().dataset.graveyardPile = "0";
    const events = cards.flatMap(({ id: object_id }): GameEvent[] => [
      { type: "ZoneChanged", data: { object_id, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 } } },
      { type: "CounterAdded", data: { object_id, counter_type: "+1/+1", count: 1 } },
    ]);
    const steps = normalizeEvents(events, positionsFor(pre, post));
    const returns = steps.flatMap(({ effects }) => effects.filter(({ event }) => event.type === "ZoneChanged"));
    expect(returns.slice(0, 12)).toMatchObject(cards.slice(0, 12).map(({ id }, index) => ({
      event: { data: { object_id: id } }, pileArrival: { index, size: 12 }, duration: 0,
    })));
    expect(returns[12].duration).toBe(400);
    expect(run(returns[12], "accept").specs).toMatchObject([{ kind: "flight", objectId: cards[12].id }]);

    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const beats = steps.filter(({ effects }) => effects.some(({ pileArrival }) => pileArrival)).slice(0, 2);
    expect(beats).toHaveLength(2);
    for (const [i, step] of beats.entries()) {
      expect(step.effects).toContain(returns[i]);
      presentEffect(returns[i], {
        stepEffects: step.effects, owningStepMs: step.duration, snapshotSeq: 5, pace: 1,
        vfxQuality: "full", reduceMotion: false,
        classic: { ...recordingClassic([]), spawnCastArc },
        cardVfx: createCardVfxPresenter(() => null),
      });
      vi.advanceTimersByTime(100);
    }
    const committedAt = performance.now();
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: events });
    for (const { id } of cards.slice(0, 2)) {
      const surface = releasedElement();
      surface.dataset.permanentCard = String(id);
      takeCardLanding(id, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    }
    const launches = spawnCastArc.mock.calls.map(([, , , board]) => board.timing?.leaveAtMs);
    expect(launches[0]).toBe(committedAt);
    expect(launches[1]).toBeGreaterThan(committedAt);
  });

  it("shares twelve board flights across all three piles and keeps the ordinary overflow route cap", () => {
    const origins = ["Graveyard", "Exile", "Library"] as const;
    const cards = Array.from({ length: 24 }, (_, i): GameObject => {
      const from = origins[i < 12 ? i % 3 : 2];
      return { ...boardObject(i + 40, from), display_visible_to_viewer: from !== "Library" };
    });
    const pre = gameState(...cards);
    const post = gameState(...cards.map((card): GameObject => ({
      ...card, zone: "Battlefield", incarnation: 2, display_visible_to_viewer: true,
    })));
    seed(pre, post);
    const events = cards.map((card): GameEvent => ({
      type: "ZoneChanged",
      data: { object_id: card.id, from: card.zone, to: "Battlefield", record: { entered_incarnation: 2 } },
    }));
    for (const from of origins) releasedElement().setAttribute(`data-${from.toLowerCase()}-pile`, "0");
    const [step] = normalizeEvents(events, positionsFor(pre, post));
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    expect(step.effects.filter(({ boardFlightPacing }) => boardFlightPacing === 1)).toHaveLength(12);
    expect(step.effects[12].duration).toBe(400);
    const layer = layerFor("accept");
    const calls: string[] = [];
    const context: ChoreographyContext = {
      stepEffects: step.effects, owningStepMs: step.duration, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic(calls), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => layer.handle),
    };
    for (const effect of step.effects) presentEffect(effect, context);
    expect(spawnCastArc).not.toHaveBeenCalled();
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: events });
    const generation = useGameStore.getState().gameSessionGeneration;
    for (const { id } of cards) {
      const surface = releasedElement();
      surface.dataset.permanentCard = String(id);
      takeCardLanding(id, 2, generation, 5, surface);
    }
    expect(spawnCastArc.mock.calls.map(([, , , board]) => board.objectId)).toEqual(cards.slice(0, 12).map(({ id }) => id));
    // Four Library cards used board flights; the next eight use ordinary flights,
    // then the Library route's own cap falls through to Classic's reveal.
    expect(layer.specs).toHaveLength(8);
    expect(layer.specs[0]).toMatchObject({
      objectId: cards[12].id, route: { from: "Library", to: "Battlefield" },
      startFace: null, endFace: { cardName: "Llanowar Elves" },
    });
    const overflow = layer.specs[0];
    expect(overflow.kind === "flight" && overflow.route.libraryPileSeat).toBeUndefined();
    expect(calls.filter((call) => call === "reveal")).toHaveLength(4);
  });

  it.each([
    ["Hand", false], ["Hand", true], ["Library", false], ["Library", true],
  ] as const)("only offers an own-art close for a lone public %s arrival (second entrant: %s)", (from, otherArrives) => {
    const prefs = usePreferencesStore.getState();
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", vfxQuality: "full", animationSpeedMultiplier: 1 });
    onTestFinished(() => { usePreferencesStore.setState(prefs); });
    const before = gameObjectFactory.land().withId(X).named("Plains").params({
      zone: from, display_visible_to_viewer: false, incarnation: 1,
    }).build();
    const after: GameObject = { ...before, zone: "Battlefield", incarnation: 2, display_visible_to_viewer: true,
      printed_ref: { oracle_id: "fixture-no-shard", face_name: before.name } };
    const event = { type: "ZoneChanged", data: {
      object_id: X, from, to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const second = { ...event, data: { ...event.data, object_id: Y } };
    const pre = gameState(before);
    const post = gameState(after, ...(otherArrives ? [{ ...after, id: Y }] : []));
    seed(pre, post);
    if (from === "Library") releasedElement().dataset.libraryPile = "0";
    else rememberReleaseFromElement(X, releasedElement());
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    const effect = step.effects[0];
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const surface = releasedElement();
    surface.dataset.permanentCard = String(X);
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: otherArrives ? [event, second] : [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    const board = spawnCastArc.mock.calls[0]?.[3];
    board?.onSettled?.(); // The mock has no renderer to release the flight's veil.
    expect(spawnCastArc.mock.calls[0]?.[0]).toBeNull();
    expect(board?.endFace?.cardName).toBe(after.name);
    if (otherArrives) expect(board?.artAim).toBeUndefined();
    else expect(board?.artAim).toEqual(expect.any(Function));
  });

  it.each(["Hand", "Graveyard", "Exile", "Library"] as const)("launches a land played from %s at the drag release pose", (from) => {
    const before = gameObjectFactory.land().withId(X).named("Forest").params({ zone: from, incarnation: 1 }).build();
    const pre = gameState(before);
    const post = gameState({ ...before, zone: "Battlefield", incarnation: 2, played_from_zone: from });
    seed(pre, post);
    if (from !== "Hand") {
      const pile = releasedElement();
      pile.setAttribute(`data-${from.toLowerCase()}-pile`, "0");
      pile.getBoundingClientRect = () => new DOMRect(10, 20, 80, 112);
    }
    rememberReleaseFromElement(X, releasedElement());
    const event = { type: "ZoneChanged", data: {
      object_id: X, from, to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    const [effect] = step.effects;
    expect(effect.pileArrival).toBeUndefined();
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const surface = document.createElement("div");
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    document.body.appendChild(surface);
    useGameStore.getState().commitEngineSnapshot({
      state: useAnimationStore.getState().animationNewState!, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    expect(spawnCastArc.mock.calls[0]?.[3].from).toMatchObject({ x: 165, y: 286 });
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);
    spawnCastArc.mock.calls[0]?.[3].onSettled?.();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it.each(["Hand", "Graveyard", "Exile", "Library"] as const)("launches a clicked land played from %s from its source zone's element", (from) => {
    const before = gameObjectFactory.land().withId(X).named("Forest").params({ zone: from, incarnation: 1 }).build();
    const pre = gameState(before);
    const post = gameState({ ...before, zone: "Battlefield", incarnation: 2, played_from_zone: from });
    seed(pre, post);
    // A click remembers no release origin: the flight leaves from the source
    // zone's own surface — the hand card, or the pile holding the card.
    const source = document.createElement("div");
    if (from === "Hand") {
      source.setAttribute("data-hand-card", "");
      source.setAttribute("data-object-id", String(X));
    } else {
      source.setAttribute(`data-${from.toLowerCase()}-pile`, "0");
      if (from === "Graveyard") source.setAttribute("data-grouped-ids", String(X));
    }
    source.getBoundingClientRect = () => new DOMRect(10, 20, 80, 112);
    Object.defineProperty(source, "offsetWidth", { value: 80 });
    Object.defineProperty(source, "offsetHeight", { value: 112 });
    document.body.appendChild(source);
    const event = { type: "ZoneChanged", data: {
      object_id: X, from, to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const [step] = normalizeEvents([event], positionsFor(pre, post));
    const [effect] = step.effects;
    expect(effect.pileArrival).toBeUndefined();
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const surface = document.createElement("div");
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    document.body.appendChild(surface);
    useGameStore.getState().commitEngineSnapshot({
      state: useAnimationStore.getState().animationNewState!, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    const [, mode, , board] = spawnCastArc.mock.calls[0];
    expect(mode).toBe("resolve-permanent");
    // Not the snapshotRect fallback at (41.5, 64), nor the landing surface.
    expect(board.from).toMatchObject({ x: 50, y: 76, w: 80, h: 112, angleDeg: 0 });
    expect(board.aim()).toMatchObject({ x: 361.5, y: 224 });
    // No release origin, so the click play takes no release hold and lands unveiled.
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
    board.onSettled?.();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("veils the whole card during the board flight and drops the veil at landing", () => {
    // Forest — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Forest", incarnation: 1 };
    const after = { ...before, zone: "Battlefield" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    rememberReleaseFromElement(X, releasedElement());
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Hand", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const effect = effectFor(event);
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: recordingClassic([]),
      cardVfx: createCardVfxPresenter(() => null),
    });
    // Taken before the commit that removes the hand card and starts its exit.
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);
    // The whole object is veiled for the flight, including the arriving surface,
    // and the landing release drops it.
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);
    clearCardLandings();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);
  });

  it("hands the release-origin veil to a cast flight until that flight settles", () => {
    // Llanowar Elves — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Llanowar Elves", incarnation: 1 };
    const after = { ...before, zone: "Stack" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    rememberReleaseFromElement(X, releasedElement());
    const event = { type: "SpellCast", data: { card_id: X, controller: 0, object_id: X, cast_incarnation: 2 } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(true);
    expect(spawnCastArc).toHaveBeenCalledTimes(1);
    spawnCastArc.mock.calls[0]?.[3].onSettled?.();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("shows a face-down resolving permanent's back, never its underlying face, to its controller", () => {
    // Llanowar Elves — “{T}: Add {G}.” cast face down via morph/disguise.
    const before = { ...boardObject(X, "Stack"), face_down: true, incarnation: 1 };
    const after = { ...before, zone: "Battlefield" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    const anchor = document.createElement("div");
    anchor.setAttribute("data-stack-entry", String(X));
    anchor.getBoundingClientRect = () => new DOMRect(300, 200, 63, 88);
    Object.defineProperty(anchor, "offsetWidth", { value: 63 });
    Object.defineProperty(anchor, "offsetHeight", { value: 88 });
    document.body.appendChild(anchor);
    onTestFinished(() => anchor.remove());
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Stack", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), snapshotRect: () => undefined, spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const surface = document.createElement("div");
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    document.body.appendChild(surface);
    onTestFinished(() => surface.remove());
    useGameStore.getState().commitEngineSnapshot({
      state: useAnimationStore.getState().animationNewState!, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    const call = spawnCastArc.mock.calls[0];
    expect(call).toBeDefined();
    expect(call?.[0]).toBeNull();
    expect(call?.[3].endFace).toBeNull();
  });

  it("shows a face-down morph cast's flight from its back on both ends", () => {
    // Llanowar Elves — “{T}: Add {G}.” cast face down via morph/disguise.
    const before = { ...boardObject(X, "Hand"), name: "Llanowar Elves", incarnation: 1 };
    const after = { ...before, zone: "Stack" as const, face_down: true, incarnation: 2 };
    seed(gameState(before), gameState(after));
    rememberReleaseFromElement(X, releasedElement());
    const event = { type: "SpellCast", data: { card_id: X, controller: 0, object_id: X, cast_incarnation: 2 } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const call = spawnCastArc.mock.calls[0];
    expect(call).toBeDefined();
    expect(call?.[0]).toBeNull();
    expect(call?.[3].endFace).toBeNull();
    // Settle the launched flight so its release-origin hold cannot leak into later tests.
    call?.[3].onSettled?.();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
  });

  it("reports a cast whose motion is reduced as unshown and holds no veil", () => {
    // Llanowar Elves — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Llanowar Elves", incarnation: 1 };
    const after = { ...before, zone: "Stack" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    rememberReleaseFromElement(X, releasedElement());
    const event = { type: "SpellCast", data: { card_id: X, controller: 0, object_id: X, cast_incarnation: 2 } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const shown = presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: true,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    expect(shown).toBe(false);
    expect(spawnCastArc).not.toHaveBeenCalled();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("drops the release-origin veil once when the launch is already aborted", () => {
    // Llanowar Elves — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Llanowar Elves", incarnation: 1 };
    const after = { ...before, zone: "Stack" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    rememberReleaseFromElement(X, releasedElement());
    const event = { type: "SpellCast", data: { card_id: X, controller: 0, object_id: X, cast_incarnation: 2 } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const lifetime = new AbortController();
    lifetime.abort();
    const unveil = vi.spyOn(useAnimationStore.getState(), "unveilFlight");
    try {
      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
        vfxQuality: "full", reduceMotion: false,
        presentationLifetime: lifetime.signal,
        classic: { ...recordingClassic([]), spawnCastArc },
        cardVfx: createCardVfxPresenter(() => null),
      });
      expect(spawnCastArc).not.toHaveBeenCalled();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(false);
      expect(unveil).toHaveBeenCalledTimes(1);
      expect(unveil).toHaveBeenCalledWith(X);
    } finally {
      unveil.mockRestore();
    }
  });

  it("leaves no veil and launches nothing when no source pose exists", () => {
    // Llanowar Elves — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Llanowar Elves", incarnation: 1 };
    const after = { ...before, zone: "Stack" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    const event = { type: "SpellCast", data: { card_id: X, controller: 0, object_id: X, cast_incarnation: 2 } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const shown = presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), snapshotRect: () => undefined, spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    expect(shown).toBe(false);
    expect(spawnCastArc).not.toHaveBeenCalled();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("drops the release-origin veil once when the arrival landing cannot be registered", () => {
    // Forest — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Forest", incarnation: 1 };
    const after = { ...before, zone: "Battlefield" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    rememberReleaseFromElement(X, releasedElement());
    // No stamped entered_incarnation: rememberCardLanding refuses the landing.
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Hand", to: "Battlefield",
    } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const unveil = vi.spyOn(useAnimationStore.getState(), "unveilFlight");
    try {
      presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
        vfxQuality: "full", reduceMotion: false,
        classic: { ...recordingClassic([]), spawnCastArc },
        cardVfx: createCardVfxPresenter(() => null),
      });
      expect(spawnCastArc).not.toHaveBeenCalled();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);
      expect(unveil).toHaveBeenCalledTimes(1);
      expect(unveil).toHaveBeenCalledWith(X);
    } finally {
      unveil.mockRestore();
    }
  });

  it.each([
    { label: "reduced motion", reduceMotion: true, vfxQuality: "full" as const },
    { label: "minimal quality", reduceMotion: false, vfxQuality: "minimal" as const },
  ])("leaves the hand copy unveiled when travel is cut at $label", ({ reduceMotion, vfxQuality }) => {
    // Forest — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Forest", incarnation: 1 };
    const after = { ...before, zone: "Battlefield" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    rememberReleaseFromElement(X, releasedElement());
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Hand", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const effect = { ...effectFor(event), boardFlightPacing: reduceMotion ? 0 : 1 };
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality, reduceMotion,
      classic: recordingClassic([]),
      cardVfx: createCardVfxPresenter(() => null),
    });
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
    clearCardLandings();
  });

  it("leaves a click play with no release origin unveiled by the flight", () => {
    // Forest — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Forest", incarnation: 1 };
    const after = { ...before, zone: "Battlefield" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Hand", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const effect = effectFor(event);
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: recordingClassic([]),
      cardVfx: createCardVfxPresenter(() => null),
    });
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
    clearCardLandings();
  });

  it.each([
    { label: "reduced motion", reduceMotion: true, vfxQuality: "full" as const },
    { label: "minimal quality", reduceMotion: false, vfxQuality: "minimal" as const },
  ])("flashes a played Forest's arrival, with no travel, at $label", ({ reduceMotion, vfxQuality }) => {
    // Forest — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Hand"), name: "Forest", incarnation: 1 };
    const after = { ...before, zone: "Battlefield" as const, incarnation: 2 };
    seed(gameState(before), gameState(after));
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Hand", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    // Reduced motion reaches here with the board pacing the dispatcher zeroes.
    const effect = { ...effectFor(event), boardFlightPacing: reduceMotion ? 0 : 1 };
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality, reduceMotion,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const surface = document.createElement("div");
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    document.body.appendChild(surface);
    useGameStore.getState().commitEngineSnapshot({
      state: useAnimationStore.getState().animationNewState!, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    expect(surface.querySelector("[data-arrival-flash]")).not.toBeNull();
    expect(spawnCastArc).not.toHaveBeenCalled();
    cancelPresentationTails();
    expect(surface.querySelector("[data-arrival-flash]")).toBeNull();
  });

  it("starts a Llanowar Elves set-down only on its stamped entry's commit and generation", () => {
    // Llanowar Elves — “{T}: Add {G}.”
    const before = { ...boardObject(X, "Stack"), name: "Llanowar Elves", incarnation: 3 };
    const after = { ...before, zone: "Battlefield" as const, incarnation: 4 };
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Stack", to: "Battlefield", record: { entered_incarnation: 4 },
    } } as const;
    const effect = effectFor(event);
    seed(gameState(before), gameState(after));
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const generation = useGameStore.getState().gameSessionGeneration;
    const surface = document.createElement("div");
    surface.getBoundingClientRect = () => new DOMRect(300, 240, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    document.body.appendChild(surface);
    const entry = document.createElement("div");
    entry.dataset.stackEntry = String(X);
    entry.getBoundingClientRect = rect;
    document.body.appendChild(entry);
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    takeCardLanding(X, 4, generation, 4, surface);
    takeCardLanding(X, 3, generation, 5, surface);
    takeCardLanding(X, 4, generation + 1, 5, surface);
    expect(spawnCastArc).not.toHaveBeenCalled();
    useGameStore.getState().commitEngineSnapshot({
      state: useAnimationStore.getState().animationNewState!, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 4, generation, 5, surface);
    expect(spawnCastArc).toHaveBeenCalledWith(
      expect.objectContaining({ cardName: "Llanowar Elves" }), "resolve-permanent", 1,
      expect.objectContaining({ objectId: X, snapshotSeq: 5 }),
    );
    expect(spawnCastArc.mock.calls[0]?.[3].aim()).toMatchObject({ x: 331.5, y: 284 });
    takeCardLanding(X, 4, generation, 5, surface);
    expect(spawnCastArc).toHaveBeenCalledTimes(1);
  });
});

describe("a pending cast StackPushed flight", () => {
  const CARD = 44;

  function presentPush() {
    const pre = gameState(boardObject(CARD, "Hand"));
    const post: GameState = {
      ...gameState(boardObject(CARD, "Hand")),
      stack: [buildStackEntry({ id: CARD, source_id: CARD })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: CARD }),
      derived: {
        stack_entry_details: {
          [CARD]: { source_name: "Llanowar Elves", kind_label: "Spell", is_pending: true },
        },
      },
    };
    seed(pre, post);
    const event = { type: "StackPushed", data: { object_id: CARD } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    return spawnCastArc;
  }

  it("aims at the stack tab when the stack UI cannot fit the held copy", () => {
    const tab = document.createElement("div");
    tab.setAttribute("data-testid", "stack-collapsed-tab");
    tab.getBoundingClientRect = () => new DOMRect(620, 210, 44, 64);
    document.body.appendChild(tab);
    onTestFinished(() => tab.remove());
    const spawnCastArc = presentPush();
    expect(spawnCastArc).toHaveBeenCalledTimes(1);
    expect(spawnCastArc.mock.calls[0]?.[3].aim()).toEqual({ x: 642, y: 242, w: 80, h: 112, angleDeg: 0 });
  });

  it("aims at the held stack slot when the stack panel fits the copy", () => {
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(600, 100, 200, 300);
    const scroller = document.createElement("div");
    scroller.setAttribute("data-stack-pile-scroller", "");
    scroller.getBoundingClientRect = () => new DOMRect(600, 140, 200, 200);
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", String(CARD));
    entry.getBoundingClientRect = () => new DOMRect(620, 160, 100, 140);
    scroller.appendChild(entry);
    panel.appendChild(scroller);
    document.body.appendChild(panel);
    onTestFinished(() => panel.remove());
    const spawnCastArc = presentPush();
    expect(spawnCastArc).toHaveBeenCalledTimes(1);
    expect(spawnCastArc.mock.calls[0]?.[3].aim()).toEqual({ x: 670, y: 230, w: 100, h: 140, angleDeg: 0 });
  });
});

describe("a cancelled cast return", () => {
  const CARD = 45;
  const bolt = (zone: GameObject["zone"]) => buildGameObject({
    id: CARD,
    name: "Lightning Bolt",
    zone,
    card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    display_visible_to_viewer: true,
  });
  const event = {
    type: "SpellCastCancelled",
    data: { player_id: 0, object_id: CARD, returned_to: "Hand" },
  } as const;

  function seedCancel() {
    const pre: GameState = {
      ...gameState(bolt("Hand")),
      stack: [buildStackEntry({ id: CARD, source_id: CARD })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: CARD }),
    };
    seed(pre, gameState(bolt("Hand")));
  }

  function mountStack() {
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(600, 100, 200, 300);
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", String(CARD));
    entry.getBoundingClientRect = () => new DOMRect(620, 160, 100, 140);
    document.body.append(panel, entry);
    onTestFinished(() => { panel.remove(); entry.remove(); });
    return entry;
  }

  function mountHold(id: number = CARD) {
    const hold = document.createElement("div");
    hold.setAttribute("data-pending-cast-hold", String(id));
    hold.getBoundingClientRect = () => new DOMRect(620, 160, 100, 140);
    Object.defineProperty(hold, "offsetWidth", { value: 100 });
    Object.defineProperty(hold, "offsetHeight", { value: 140 });
    document.body.appendChild(hold);
    onTestFinished(() => hold.remove());
    return hold;
  }

  function presentCancel(options: {
    reduceMotion?: boolean; pace?: number; vfxQuality?: "full" | "minimal";
    spawn?: ClassicPresenter["spawnCastArc"];
  } = {}) {
    const effect = effectFor(event);
    const spawnCastArc = options.spawn
      ? vi.fn<ClassicPresenter["spawnCastArc"]>(options.spawn)
      : vi.fn<ClassicPresenter["spawnCastArc"]>();
    const shown = presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: options.pace ?? 1,
      vfxQuality: options.vfxQuality ?? "full", reduceMotion: options.reduceMotion ?? false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    return { shown, spawnCastArc };
  }

  it("returns Lightning Bolt from the held copy to the owner's hand", () => {
    mountStack();
    const hold = mountHold();
    seedCancel();
    const { shown, spawnCastArc } = presentCancel();
    expect(shown).toBe(true);
    expect(spawnCastArc).toHaveBeenCalledTimes(1);
    const call = spawnCastArc.mock.calls[0]!;
    expect(call[0]).toMatchObject({ cardName: "Lightning Bolt" });
    expect(call[1]).toBe("stack-transfer");
    expect(call[2]).toBe(1);
    expect(call[3].from).toEqual({ x: 670, y: 230, w: 100, h: 140, angleDeg: 0 });
    expect(call[3].endFace).toMatchObject({ cardName: "Lightning Bolt" });
    // Once the commit removed the held copy, the flight aims at the real hand card.
    hold.remove();
    const hand = document.createElement("div");
    hand.setAttribute("data-hand-card", "");
    hand.dataset.objectId = String(CARD);
    hand.getBoundingClientRect = () => new DOMRect(120, 520, 60, 84);
    Object.defineProperty(hand, "offsetWidth", { value: 60 });
    Object.defineProperty(hand, "offsetHeight", { value: 84 });
    document.body.appendChild(hand);
    onTestFinished(() => hand.remove());
    expect(call[3].aim()).toEqual({ x: 150, y: 562, w: 60, h: 84, angleDeg: 0 });
  });

  it("falls back to the stack entry pose when no held copy is drawn", () => {
    mountStack();
    seedCancel();
    const { shown, spawnCastArc } = presentCancel();
    expect(shown).toBe(true);
    expect(spawnCastArc.mock.calls[0]?.[3].from).toEqual({ x: 670, y: 230, w: 100, h: 140, angleDeg: 0 });
  });

  it("skips the return when the held copy is hidden behind the incoming cast flight", () => {
    mountStack();
    const hold = mountHold();
    hold.style.visibility = "hidden";
    seedCancel();
    const { shown, spawnCastArc } = presentCancel();
    expect(shown).toBe(false);
    expect(spawnCastArc).not.toHaveBeenCalled();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(CARD)).toBe(false);
  });

  it("skips the return when no held copy is drawn and the stack entry is hidden behind the incoming cast flight", () => {
    // Lightning Bolt — “Lightning Bolt deals 3 damage to any target.”
    const entry = mountStack();
    entry.style.visibility = "hidden";
    seedCancel();
    const { shown, spawnCastArc } = presentCancel();
    expect(shown).toBe(false);
    expect(spawnCastArc).not.toHaveBeenCalled();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(CARD)).toBe(false);
  });

  describe("returning to the command zone", () => {
    const COMMANDER = 46;
    const atraxa = (zone: GameObject["zone"]) => buildGameObject({
      id: COMMANDER,
      name: "Atraxa, Praetors' Voice",
      zone,
      card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Phyrexian", "Angel", "Horror"] },
      display_visible_to_viewer: true,
    });
    const commandEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: COMMANDER, returned_to: "Command" },
    } as const;

    function seedCommandCancel() {
      const pre: GameState = {
        ...gameState(atraxa("Command")),
        stack: [buildStackEntry({ id: COMMANDER, source_id: COMMANDER })],
        waiting_for: buildManaPaymentWaitingFor(),
        has_pending_cast: true,
        pending_cast: buildPendingCast({ object_id: COMMANDER }),
      };
      seed(pre, gameState(atraxa("Command")));
    }

    function presentCommandCancel() {
      const effect = effectFor(commandEvent);
      const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
      const shown = presentEffect(effect, {
        stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
        vfxQuality: "full", reduceMotion: false,
        classic: { ...recordingClassic([]), spawnCastArc },
        cardVfx: createCardVfxPresenter(() => null),
      });
      return { shown, spawnCastArc };
    }

    it("skips the return when no real Command card anchor is mounted", () => {
      mountStack();
      mountHold(COMMANDER);
      seedCommandCancel();
      const { shown, spawnCastArc } = presentCommandCancel();
      expect(shown).toBe(false);
      expect(spawnCastArc).not.toHaveBeenCalled();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(COMMANDER)).toBe(false);
    });

    it("skips the return even when a real Command card anchor is mounted", () => {
      mountStack();
      mountHold(COMMANDER);
      const anchor = document.createElement("div");
      anchor.setAttribute("data-command-card", String(COMMANDER));
      anchor.getBoundingClientRect = () => new DOMRect(300, 200, 80, 112);
      Object.defineProperty(anchor, "offsetWidth", { value: 80 });
      Object.defineProperty(anchor, "offsetHeight", { value: 112 });
      document.body.appendChild(anchor);
      onTestFinished(() => anchor.remove());
      seedCommandCancel();
      const { shown, spawnCastArc } = presentCommandCancel();
      expect(shown).toBe(false);
      expect(spawnCastArc).not.toHaveBeenCalled();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(COMMANDER)).toBe(false);
    });
  });

  it("drops the return flight when the card is cast again or leaves the returned zone", () => {
    mountStack();
    mountHold();
    seedCancel();
    const { spawnCastArc } = presentCancel();
    const board = spawnCastArc.mock.calls[0]![3];
    const post = useAnimationStore.getState().animationNewState!;
    expect(board.accepts(post, new Set<GameEvent>([event]))).toBe(true);
    const recast: GameState = {
      ...post,
      stack: [buildStackEntry({ id: CARD, source_id: CARD })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: CARD }),
      derived: {
        stack_entry_details: {
          [CARD]: { source_name: "Lightning Bolt", kind_label: "Spell", is_pending: true },
        },
      },
    };
    expect(board.stillThere(recast)).toBe(false);
    expect(board.accepts(recast, new Set<GameEvent>([event]))).toBe(false);
    expect(board.stillThere(gameState(bolt("Graveyard")))).toBe(false);
  });

  it("reports an arc the host settled synchronously as unshown", () => {
    // document.hidden, motion off or speed 0 makes spawnBoardArc settle inside the call.
    mountStack();
    mountHold();
    seedCancel();
    const { shown, spawnCastArc } = presentCancel({
      spawn: (_snapshot, _mode, _pace, board) => { board.onSettled?.(); },
    });
    expect(spawnCastArc).toHaveBeenCalledTimes(1);
    expect(shown).toBe(false);
  });

  it.each([
    { label: "reduced motion", reduceMotion: true, pace: 1, vfxQuality: "full" as const, stackSurface: true },
    { label: "speed 0", reduceMotion: false, pace: 0, vfxQuality: "full" as const, stackSurface: true },
    { label: "minimal vfx quality", reduceMotion: false, pace: 1, vfxQuality: "minimal" as const, stackSurface: true },
    { label: "no stack surface", reduceMotion: false, pace: 1, vfxQuality: "full" as const, stackSurface: false },
  ])("presents nothing and adds no wait at $label", ({ reduceMotion, pace, vfxQuality, stackSurface }) => {
    if (stackSurface) mountStack();
    mountHold();
    seedCancel();
    const { shown, spawnCastArc } = presentCancel({ reduceMotion, pace, vfxQuality });
    expect(shown).toBe(false);
    expect(spawnCastArc).not.toHaveBeenCalled();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(CARD)).toBe(false);
  });
});

describe("a card leaving the stack", () => {
  const CARD = 42;

  function mountStack(entryTop: number | null) {
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(700, 100, 200, 300);
    const scroller = document.createElement("div");
    scroller.setAttribute("data-stack-pile-scroller", "");
    scroller.getBoundingClientRect = () => new DOMRect(700, 140, 200, 200);
    document.body.append(panel, scroller);
    onTestFinished(() => { panel.remove(); scroller.remove(); });
    if (entryTop === null) return;
    const top = entryTop;
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", String(CARD));
    entry.getBoundingClientRect = () => new DOMRect(720, top, 100, 140);
    document.body.append(entry);
    onTestFinished(() => entry.remove());
  }

  function presentLeavingStack() {
    const card = (zone: GameObject["zone"]) => buildGameObject({
      id: CARD, name: "Opt", zone,
      card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
      display_visible_to_viewer: true,
    });
    seed(gameState(card("Stack")), gameState(card("Graveyard")));
    const event = { type: "ZoneChanged", data: {
      object_id: CARD, from: "Stack", to: "Graveyard",
    } } as const;
    const effect = effectFor(event);
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 500, snapshotSeq: 1, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    return spawnCastArc;
  }

  it("starts from the measured stack entry pose", () => {
    mountStack(160);
    const spawnCastArc = presentLeavingStack();
    expect(spawnCastArc.mock.calls[0]?.[3].from).toMatchObject({ x: 770, y: 230, w: 100, h: 140 });
  });

  it("falls back to the panel when the entry is clipped", () => {
    mountStack(300);
    const spawnCastArc = presentLeavingStack();
    expect(spawnCastArc.mock.calls[0]?.[3].from).toMatchObject({ x: 800, y: 250, w: 80, h: 112 });
  });

  it("launches nothing when the entry is missing", () => {
    mountStack(null);
    const spawnCastArc = presentLeavingStack();
    expect(spawnCastArc).not.toHaveBeenCalled();
  });
});

describe("resolving permanent arrival cue", () => {
  function llanowar(id: number, zone: GameObject["zone"], incarnation: number): GameObject {
    return buildGameObject({
      id, name: "Llanowar Elves", zone, incarnation, power: 1, toughness: 1,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Druid"] },
      display_visible_to_viewer: true,
    });
  }

  function runArrival(still: boolean) {
    useGameStore.setState({ lastCommittedSeq: 0 });
    const before = llanowar(X, "Stack", 3);
    const after: GameObject = { ...before, zone: "Battlefield", incarnation: 4 };
    seed(gameState(before), gameState(after));
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Stack", to: "Battlefield", record: { entered_incarnation: 4 },
    } } as const;
    const effect = { ...effectFor(event), boardFlightPacing: still ? 0 : 1 };
    const calls: string[] = [];
    // The resolving card leaves from its stack entry, which is on screen before it resolves.
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", String(X));
    entry.getBoundingClientRect = () => new DOMRect(300, 200, 63, 88);
    document.body.appendChild(entry);
    onTestFinished(() => entry.remove());
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    presentEffect(effect, {
      stepEffects: [effect], owningStepMs: 0, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: still,
      classic: { ...recordingClassic(calls), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    });
    const surface = document.createElement("div");
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    document.body.appendChild(surface);
    onTestFinished(() => surface.remove());
    useGameStore.getState().commitEngineSnapshot({
      state: useAnimationStore.getState().animationNewState!, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: [event] });
    takeCardLanding(X, 4, useGameStore.getState().gameSessionGeneration, 5, surface);
    return { calls, spawnCastArc, surface };
  }

  it("gives a resolving permanent exactly one arrival cue", () => {
    const normal = runArrival(false);
    expect(normal.spawnCastArc).toHaveBeenCalledTimes(1);
    expect(normal.calls.filter((call) => call === "reveal" || call.startsWith("particles.summonBurst"))).toEqual([]);
    clearCardLandings();
    cancelPresentationTails();

    const still = runArrival(true);
    expect(still.spawnCastArc).not.toHaveBeenCalled();
    expect(still.surface.querySelectorAll("[data-arrival-flash]")).toHaveLength(1);
    expect(still.calls.filter((call) => call === "reveal" || call.startsWith("particles.summonBurst"))).toEqual([]);
    clearCardLandings();
    cancelPresentationTails();
  });

  it("gives an arrival past the batch cap a landing press without travel", () => {
    useGameStore.setState({ lastCommittedSeq: 0 });
    const ids = Array.from({ length: FLIGHT_BATCH_MAX + 1 }, (_, index) => 200 + index);
    const overflowId = ids[FLIGHT_BATCH_MAX];
    const pre = gameState(...ids.map((id) => llanowar(id, "Stack", 1)));
    const post = gameState(...ids.map((id) => llanowar(id, "Battlefield", 2)));
    seed(pre, post);
    const events = ids.map((id): GameEvent => ({
      type: "ZoneChanged",
      data: { object_id: id, from: "Stack", to: "Battlefield", record: { entered_incarnation: 2 } },
    }));
    const effects = events.map(effectFor);
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", String(overflowId));
    entry.getBoundingClientRect = () => new DOMRect(300, 200, 63, 88);
    document.body.appendChild(entry);
    onTestFinished(() => entry.remove());
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const context: ChoreographyContext = {
      stepEffects: effects, owningStepMs: 500, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: false,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    };
    for (const effect of effects) presentEffect(effect, context);
    const surface = document.createElement("div");
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    const animate = vi.fn(() => ({ cancel: vi.fn(), finished: Promise.resolve() }));
    Object.defineProperty(surface, "animate", { value: animate });
    document.body.appendChild(surface);
    onTestFinished(() => surface.remove());
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: events });
    takeCardLanding(overflowId, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    expect(animate).toHaveBeenCalledTimes(1);
    expect(spawnCastArc).not.toHaveBeenCalled();
    cancelPresentationTails();
  });

  it("flashes an arrival past the batch cap when motion is reduced", () => {
    useGameStore.setState({ lastCommittedSeq: 0 });
    const ids = Array.from({ length: FLIGHT_BATCH_MAX + 1 }, (_, index) => 200 + index);
    const overflowId = ids[FLIGHT_BATCH_MAX];
    const pre = gameState(...ids.map((id) => llanowar(id, "Stack", 1)));
    const post = gameState(...ids.map((id) => llanowar(id, "Battlefield", 2)));
    seed(pre, post);
    const events = ids.map((id): GameEvent => ({
      type: "ZoneChanged",
      data: { object_id: id, from: "Stack", to: "Battlefield", record: { entered_incarnation: 2 } },
    }));
    const effects = events.map((event) => ({ ...effectFor(event), boardFlightPacing: 0 }));
    const spawnCastArc = vi.fn<ClassicPresenter["spawnCastArc"]>();
    const context: ChoreographyContext = {
      stepEffects: effects, owningStepMs: 500, snapshotSeq: 5, pace: 1,
      vfxQuality: "full", reduceMotion: true,
      classic: { ...recordingClassic([]), spawnCastArc },
      cardVfx: createCardVfxPresenter(() => null),
    };
    for (const effect of effects) presentEffect(effect, context);
    const surface = document.createElement("div");
    surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
    Object.defineProperty(surface, "offsetWidth", { value: 63 });
    Object.defineProperty(surface, "offsetHeight", { value: 88 });
    const animate = vi.fn();
    Object.defineProperty(surface, "animate", { value: animate });
    document.body.appendChild(surface);
    onTestFinished(() => surface.remove());
    useGameStore.getState().commitEngineSnapshot({
      state: post, seq: 5, legalResult: buildLegalActionsResult(),
    }, { presentedEvents: events });
    takeCardLanding(overflowId, 2, useGameStore.getState().gameSessionGeneration, 5, surface);
    expect(surface.querySelectorAll("[data-arrival-flash]")).toHaveLength(1);
    expect(animate).not.toHaveBeenCalled();
    expect(spawnCastArc).not.toHaveBeenCalled();
    cancelPresentationTails();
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
