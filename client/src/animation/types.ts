import type { GameEvent, GameState } from "../adapter/types";
import type { CombatStrikeBand } from "./combatStrike";
import { damageCauseOf } from "./damageCause";

/** Visual effects tier.
 *  - `full`: New-style card flights with a drop shadow, and landing dust when
 *    a card lands on the battlefield. Pixel ratio is capped lower on touch
 *    devices than on desktop.
 *  - `reduced`: the same flights and paths, with no shadow or dust, at a pixel
 *    ratio no higher than `full`'s touch cap.
 *  - `minimal`: today's animations in either style; no overlay, canvas or
 *    renderer is created.
 *  Non-flight effects keep their own tier gates. */
export type VfxQuality = "full" | "reduced" | "minimal";

/** Card-animation style, independent of {@link VfxQuality}. `"webgl"` is the
 *  New style: WebGL card effects drawn on the shared overlay. `"classic"` is the
 *  pre-overlay DOM/framer-motion animations, the same path the New style falls
 *  back to when WebGL is unavailable. */
export type CardAnimationStyle = "webgl" | "classic";

/** Continuous animation-speed multiplier. `0` short-circuits the wait entirely
 *  (the legacy "instant" mode). Values above 1 slow things down; below 1 speed
 *  things up. The slider in settings exposes this directly. */
export const ANIMATION_SPEED_DEFAULT = 1.0;
export const ANIMATION_SPEED_MIN = 0;
export const ANIMATION_SPEED_MAX = 2;
export const ANIMATION_SPEED_STEP = 0.05;

/** Per-category pacing multipliers applied to event durations *before* the
 *  global animation-speed multiplier. The `category()` lookup below routes
 *  every animated event into exactly one of these buckets. */
export type PacingCategory = "effects" | "combat" | "banners";

export const PACING_CATEGORIES: readonly PacingCategory[] = ["effects", "combat", "banners"] as const;

// Per-category labels/descriptions are frontend-authored display text and are
// translated at the render site via `t("pacing.labels.<category>")` /
// `t("pacing.descriptions.<category>")` (settings namespace).

export const PACING_DEFAULT = 1.0;
export const PACING_MIN = 0;
export const PACING_MAX = 2;
export const PACING_STEP = 0.05;

export function defaultPacingMultipliers(): Record<PacingCategory, number> {
  return { effects: PACING_DEFAULT, combat: PACING_DEFAULT, banners: PACING_DEFAULT };
}

/** Maps an event type to its pacing category. Anything not listed falls into
 *  `"effects"`. Keep the table sparse — only events that need a non-default
 *  category appear here. */
const EVENT_PACING_CATEGORY: Record<string, PacingCategory> = {
  DamageDealt: "combat",
  GroupedDamageFlurry: "combat",
};

export function eventCategory(eventType: string): PacingCategory {
  return EVENT_PACING_CATEGORY[eventType] ?? "effects";
}

export type GroupedDamageFlurryEvent = {
  type: "GroupedDamageFlurry";
  data: {
    player_id: number;
    source_ids: number[];
    total_damage: number;
    hit_count: number;
  };
};

export type AnimationEvent = GameEvent | GroupedDamageFlurryEvent;

export interface StepEffect {
  event: AnimationEvent;
  duration: number;
  displayOnly?: true;
  /** Index of the engine LifeChanged in its batch, retained through regrouping.
   *  Presentation metadata only; never part of the event payload. */
  sourceEventOrder?: number;
  /** This effect's combat strike band, decided once by `normalizeEvents` from
   *  the pre-event state. Absent for non-combat damage and for calls with no
   *  pre-event state (today's fixed slam). */
  strikeBand?: CombatStrikeBand;
}

export interface AnimationStep {
  effects: StepEffect[];
  duration: number;
}

export type PositionSnapshot = Map<number, DOMRect>;

/** Combat pacing defaults (normal speed). */
export const COMBAT_ENGAGEMENT_DURATION_MS = 900;
export const GROUPED_COMBAT_DAMAGE_THRESHOLD = 12;
export const GROUPED_COMBAT_DAMAGE_DURATION_MS = 900;
export const GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS = 260;
export const DAMAGE_FLURRY_SOURCE_SAMPLE_LIMIT = 16;
export const DAMAGE_FLURRY_PROJECTILE_MIN = 8;
export const DAMAGE_FLURRY_PROJECTILE_MAX = 32;
export const DAMAGE_FLURRY_TRAIL_PARTICLE_MAX = 96;
export const GROUPED_EVENT_RUN_THRESHOLD = 8;
export const GROUPED_TOKEN_CREATION_THRESHOLD = GROUPED_EVENT_RUN_THRESHOLD;

/** Base duration of the meld forge-and-flip animation, before pacing. */
export const MELD_FORGE_DURATION_MS = 3200;

/**
 * Phase boundaries of the meld animation, as fractions of its duration: the
 * two cards gather over the anvil, take three hammer blows, fuse into one
 * white-hot blank, and the blank turns over to the combined oversized face.
 * The tail after `flipped` holds the revealed card while it cools.
 */
export const MELD_FORGE_PHASES = {
  gathered: 0.2,
  strikes: [0.3, 0.4, 0.5],
  fused: 0.58,
  flipped: 0.8,
} as const;

export const PT_GLOW_MS = 700;
export const PT_GLOW_STEP_MS = 150;

export const EVENT_DURATIONS: Record<string, number> = {
  PowerToughnessChanged: PT_GLOW_STEP_MS,
  ZoneChanged: 400,
  DamageDealt: COMBAT_ENGAGEMENT_DURATION_MS,
  LifeChanged: 300,
  SpellCast: 500,
  CreatureDestroyed: 400,
  TokenCreated: 400,
  CounterAdded: 200,
  CounterRemoved: 200,
  PermanentTapped: 200,
  PermanentUntapped: 200,
  Melded: MELD_FORGE_DURATION_MS,
};

export const DEFAULT_DURATION = 200;


/** How long the card slam's flight phase takes before impact (ms, before the
 *  speed multiplier). */
export const CARD_SLAM_FLIGHT_MS = 200;

/** How long a slam with no combat band lasts in total (ms, before the speed
 *  multiplier): today's 200 ms flight, 80 ms recoil and 220 ms return become
 *  one continuous 500 ms swing. */
export const CARD_SLAM_TOTAL_MS = 500;

/** How long a slam with no combat band takes to return: the rest of its total.
 *  Combat bands live in `combatStrike`. */
export const CARD_SLAM_RETURN_MS = CARD_SLAM_TOTAL_MS - CARD_SLAM_FLIGHT_MS;

export function isPlayerDamageAnimationEvent(event: AnimationEvent, playerId: number): boolean {
  if (event.type === "GroupedDamageFlurry") {
    return event.data.player_id === playerId;
  }
  return event.type === "DamageDealt" && "Player" in event.data.target && event.data.target.Player === playerId;
}

/** CR 120.3a: whether `hit` is the damage whose life loss `life` reports. The
 *  engine names that damage's source on the loss (`damage_source`); a change it
 *  does not name is no hit's. */
export function isLossOfHit(life: AnimationEvent, hit: AnimationEvent): boolean {
  if (life.type !== "LifeChanged") return false;
  const { player_id, damage_source } = life.data;
  if (damage_source === undefined || !isPlayerDamageAnimationEvent(hit, player_id)) return false;
  if (hit.type === "GroupedDamageFlurry") return hit.data.source_ids.includes(damage_source);
  return hit.type === "DamageDealt" && hit.data.source_id === damage_source;
}

/** How long a card VFX damage cause (a thrown fireball, a lightning strike)
 *  takes to reach its target (ms, before speed multiplier). */
export const DAMAGE_CAUSE_IMPACT_MS = 440;

/** How long damage takes to reach what it hits: its cause's strike, else the
 *  source's slam. */
function damageFlightMs(
  event: AnimationEvent,
  causeState: GameState | null,
  strikeBand: CombatStrikeBand | undefined,
): number {
  return damageCauseOf(event, causeState)
    ? DAMAGE_CAUSE_IMPACT_MS
    : (strikeBand?.flightMs ?? CARD_SLAM_FLIGHT_MS);
}

/** When `event`'s hit lands. `causeState` is the pre-event state when card VFX
 *  present damage causes (`damageCauseOf`), else `null`. `strikeBand` is the
 *  band the normalizer carried on the effect; without one (non-combat damage,
 *  no pre-event state) the fixed slam timing is today's. */
export function impactDelayMsForAnimationEvent(
  event: AnimationEvent,
  causeState: GameState | null = null,
  strikeBand?: CombatStrikeBand,
): number {
  if (event.type === "GroupedDamageFlurry") return GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS;
  if (event.type === "DamageDealt") {
    if ("Player" in event.data.target) return damageFlightMs(event, causeState, strikeBand);
    // A creature strike lands when its slam does; only a carried band (a
    // combat hit normalized from the pre-event state) reports it.
    return strikeBand?.flightMs ?? 0;
  }
  return 0;
}

/**
 * How long after its step begins a life change for `playerId` visually lands,
 * before the speed multiplier.
 *
 * A life change is presented by whatever hit caused it — a card slam or damage
 * cause for direct player damage, the flurry for a collapsed swarm — so the delay comes from that
 * impact event: a hit's own loss (`isLossOfHit`) takes that hit's delay, and any
 * other change waits for the seat's first hit in the step. A seat the step does
 * not hit waits for the last damage in it to land, whatever it hits: lifelink's
 * gain (CR 120.3f) goes to the source's controller, which the step need not hit
 * (and which may also be the seat damaged). It is zero when
 * the step has no damage (a drain, a paid cost). The displayed total, its
 * flash, and the impact VFX must land together, so every one of them resolves the
 * delay here rather than each picking its own impact event out of the step.
 */
export function lifeChangeImpactDelayMs(
  lifeEffect: StepEffect,
  effects: readonly StepEffect[],
  playerId: number,
  causeState: GameState | null = null,
): number {
  const playerDamageEffect =
    effects.find((effect) => isLossOfHit(lifeEffect.event, effect.event))
    ?? effects.find((effect) => isPlayerDamageAnimationEvent(effect.event, playerId));
  if (playerDamageEffect) {
    return impactDelayMsForAnimationEvent(
      playerDamageEffect.event, causeState, playerDamageEffect.strikeBand,
    );
  }
  // A hit asks this too, for its own reduced-motion clock; it never waits for
  // damage to someone else.
  if (lifeEffect.event.type !== "LifeChanged") return 0;
  return latestOf(effects, (effect) => damageLandingMs(effect, causeState));
}

/** The largest `ms` over a step's effects, or 0. A loop: a grouped step can hold
 *  more effects than a call can take as arguments. */
function latestOf(effects: readonly StepEffect[], ms: (effect: StepEffect) => number): number {
  return effects.reduce((latest, effect) => Math.max(latest, ms(effect)), 0);
}

/** The last moment in a step at which one of its hits or life changes lands,
 *  before the speed multiplier. The step must not end ahead of it. */
export function latestLandingMs(effects: readonly StepEffect[], causeState: GameState | null): number {
  return latestOf(effects, (effect) => effect.event.type === "LifeChanged"
    ? lifeChangeImpactDelayMs(effect, effects, effect.event.data.player_id, causeState)
    : damageLandingMs(effect, causeState));
}

/** When `effect`'s damage visibly lands, or 0 for an effect that is not damage.
 *  A struck permanent takes as long to reach as a struck player. */
export function damageLandingMs(effect: StepEffect, causeState: GameState | null): number {
  const { event, strikeBand } = effect;
  if (event.type === "DamageDealt" && !("Player" in event.data.target)) {
    return damageFlightMs(event, causeState, strikeBand);
  }
  return impactDelayMsForAnimationEvent(event, causeState, strikeBand);
}

/** Base "your turn / opponent's turn" banner display duration, before any
 *  pacing multipliers apply. */
export const TURN_BANNER_DURATION_MS = 1500;

/** Base time an ability roll's result stays on screen after its dice or coin
 *  land, before the animation speed multiplier. The overlay's close countdown
 *  starts at the landing (uiStore `settleDiceRoll`), so a result that lands
 *  within `DICE_ROLL_LANDING_TIMEOUT_MS` keeps its full beat however long the
 *  3D chunk and WebGL took to start. */
export const DICE_RESULT_HOLD_MS = 1200;

/** Floor for that beat at fast animation speeds, so the result stays readable
 *  however fast the tumble plays. Instant speed (0) skips the overlay instead. */
export const DICE_RESULT_MIN_HOLD_MS = 800;

/** Base minimum time an ability roll stays on screen from when it shows,
 *  before the animation speed multiplier: about one tumble plus the result's
 *  beat. A result that shows at once (the static face under reduced motion or
 *  without WebGL) gets about the time an animated roll takes. */
export const DICE_ROLL_MIN_DURATION_MS = 2400;

/** Wall-clock wait for an ability roll's landing report, after which its
 *  result shows as the static face and counts down from there (a 3D chunk that
 *  never arrives, or a renderer that stops drawing). It is not speed-scaled: it
 *  must outlast the slowest landing, a 3.2s tumble at the slowest speed, plus
 *  the 3D chunk's load and WebGL start-up. */
export const DICE_ROLL_LANDING_TIMEOUT_MS = 8000;
