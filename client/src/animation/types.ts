import type { GameEvent, GameState, SubmitResult, Zone } from "../adapter/types";
import type { CardDrawFlight } from "./cardDrawFlights.ts";
import type { CombatStrikeBand } from "./combatStrike";
import type { QuietRemovalTiming } from "./quietRemoval.ts";
import type { CardPose } from "../components/animation/cardVfx/cardAnchors.ts";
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
  drawFlight?: CardDrawFlight;
  /** Batch-classified departure; null means this move has no quiet cue. */
  quietRemoval?: QuietRemovalTiming | null;
  /** The paired move's destination, including across step boundaries. */
  reportedBattlefieldExit?: Zone | null;
  /** This departure is of a card that had already left and returned in the batch. */
  repeatDeparture?: true;
  /** Category pacing for an uncovered departure; zero means commit without motion. */
  quietRemovalPacing?: number;
  /** Presentation-only pace of a cast, cancelled return, stack exit or board landing. */
  boardFlightPacing?: number;
  /** Pre-commit pile pose and this arrival's slot across the update.
   *  `delivery` is the reply's delivery fact, carried so only an explicitly
   *  advanced arrival may omit its presented receipt. */
  pileArrival?: { from: CardPose; index: number; size: number; delivery?: SubmitResult["delivery"] };
  /** Presentation-only pace of an all-targets-illegal report; it never changes the step's wait. */
  targetsIllegalPacing?: number;
  /** Presentation-only pace of an activated permanent's copy to the stack. */
  activationCopyPacing?: number;
  /** Cue a reported draw/deal. */
  drawSound?: true;
  /** Index of the engine LifeChanged in its batch, retained through regrouping.
   *  Presentation metadata only; never part of the event payload. */
  sourceEventOrder?: number;
  /** This effect's combat strike band, decided once by `normalizeEvents` from
   *  the pre-event state. Absent for non-combat damage and for calls with no
   *  pre-event state (today's fixed slam). */
  strikeBand?: CombatStrikeBand;
  /** The amount of each shield this hit shows, in order. The hit's own amount is what was dealt: 0 when
   *  all of it was prevented, and then it swings but hurts nothing (`withPreventedHits`). */
  prevented?: readonly number[];
  /** How long each of its shields has before the next one on the same target, before pace; absent when none follows in its batch (`shareShieldTime`). */
  shieldMs?: number;
  /** Shields with the same number land together, so they take turns; a later hit's take the place of an earlier one's once those could be read (`shareShieldTime`). */
  shieldHit?: number;
}

export interface AnimationStep {
  effects: StepEffect[];
  duration: number;
}

export interface PositionSnapshot extends Map<number, DOMRect> {
  piles: Map<string, CardPose>;
}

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
 *  does not name is no hit's. A named change with `amount > 0` is a lifelink
 *  gain (`isGainOfSource`), never a loss; every other named change is a loss,
 *  including an amount-0 loss a replacement reduced to nothing. */
export function isLossOfHit(life: AnimationEvent, hit: AnimationEvent): boolean {
  if (life.type !== "LifeChanged") return false;
  const { player_id, amount, damage_source } = life.data;
  if (damage_source === undefined || amount > 0 || !isPlayerDamageAnimationEvent(hit, player_id)) return false;
  if (hit.type === "GroupedDamageFlurry") return hit.data.source_ids.includes(damage_source);
  return hit.type === "DamageDealt" && hit.data.source_id === damage_source;
}

/** CR 120.3f + CR 702.15b: whether `life` is a lifelink gain (`amount > 0` with a
 *  named `damage_source`) and `hit` is damage that source dealt, to ANY recipient:
 *  the engine reports one source's gain after that source's hits, whatever they hit. */
export function isGainOfSource(life: AnimationEvent, hit: AnimationEvent): boolean {
  if (life.type !== "LifeChanged") return false;
  const { amount, damage_source } = life.data;
  if (damage_source === undefined || amount <= 0) return false;
  if (hit.type === "GroupedDamageFlurry") return hit.data.source_ids.includes(damage_source);
  return hit.type === "DamageDealt" && hit.data.source_id === damage_source;
}

/** The step effects that are damage of the source a named gain `life` follows. */
export function hitsOfSource(life: AnimationEvent, effects: readonly StepEffect[]): StepEffect[] {
  return effects.filter((effect) => isGainOfSource(life, effect.event));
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
 * Predicted contact for the sound timeline only, before the speed multiplier.
 * Visual presentation uses StepLandings reports instead.
 */
export function lifeChangeImpactDelayMs(
  lifeEffect: StepEffect,
  effects: readonly StepEffect[],
  playerId: number,
  causeState: GameState | null = null,
): number {
  // A named gain waits for every hit of its own source, whoever they hit.
  const sourceHits = hitsOfSource(lifeEffect.event, effects);
  if (sourceHits.length > 0) return latestOf(sourceHits, (effect) => damageLandingMs(effect, causeState));
  // A named gain with no hit of its source in the step (a resumed gain) is not
  // timed by an unrelated hit on the same seat: it takes the all-hits wait.
  const namedGain = lifeEffect.event.type === "LifeChanged"
    && lifeEffect.event.data.damage_source !== undefined && lifeEffect.event.data.amount > 0;
  const playerDamageEffect =
    effects.find((effect) => isLossOfHit(lifeEffect.event, effect.event))
    ?? (namedGain ? undefined : effects.find((effect) => isPlayerDamageAnimationEvent(effect.event, playerId)));
  if (playerDamageEffect) {
    return impactDelayMsForAnimationEvent(
      playerDamageEffect.event, causeState, playerDamageEffect.strikeBand,
    );
  }
  if (lifeEffect.event.type !== "LifeChanged") return 0;
  return latestOf(effects, (effect) => damageLandingMs(effect, causeState));
}

/** The largest `ms` over a step's effects, or 0. A loop: a grouped step can hold
 *  more effects than a call can take as arguments. */
function latestOf(effects: readonly StepEffect[], ms: (effect: StepEffect) => number): number {
  return effects.reduce((latest, effect) => Math.max(latest, ms(effect)), 0);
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
/** The normal-motion banner's root fades to transparent in this time. */
export const TURN_BANNER_FADE_MS = 250;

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
