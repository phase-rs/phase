import type { GameState } from "../adapter/types";
import type { SwingShape } from "./swingPath";
import type { AnimationEvent } from "./types";
import { CARD_SLAM_FLIGHT_MS, CARD_SLAM_RETURN_MS, CARD_SLAM_TOTAL_MS } from "./types";

/** The shallowest raise: the quick strike's arc, shared by a slam with no band. */
const QUICK_ARC = 0.4;

/**
 * One combat strike's timing and shape. All times are base milliseconds,
 * before the presentation pace multiplier. `arc` is how far the swing raises
 * the card, and `heavy` swaps the quick lunge for the creeping heavy wind-up.
 */
export type CombatStrikeBand = SwingShape;

/**
 * The one authority for combat strike bands, by the striking creature's power
 * in the pre-event state.
 *
 * Power 4 and up uses the heavy strike shape; the arc deepens with power.
 * Unknown or missing power uses `medium`, the 2-3 band.
 */
export const COMBAT_STRIKE_BANDS = {
  /** Power <= 1: the quick lunge, 300 ms to contact. */
  light: { flightMs: 300, returnMs: 460, heavy: false, arc: QUICK_ARC },
  /** Power 2-3, and unknown power. */
  medium: { flightMs: 360, returnMs: 560, heavy: false, arc: 0.6 },
  /** Power 4-7. */
  heavy: { flightMs: 540, returnMs: 760, heavy: true, arc: 0.85 },
  /** Power 8+. */
  colossal: { flightMs: 700, returnMs: 980, heavy: true, arc: 1 },
} as const satisfies Record<string, CombatStrikeBand>;

/**
 * A slam with no band (non-combat damage, or no pre-event state): today's
 * `CARD_SLAM_FLIGHT_MS` impact, `CARD_SLAM_TOTAL_MS` in all, and the quick
 * shape at the shallowest arc.
 */
export const FIXED_SLAM: CombatStrikeBand = {
  flightMs: CARD_SLAM_FLIGHT_MS,
  returnMs: CARD_SLAM_RETURN_MS,
  heavy: false,
  arc: QUICK_ARC,
};

/** The band for a striking creature's power; `null`/unknown uses 2-3. */
export function combatStrikeBandForPower(power: number | null | undefined): CombatStrikeBand {
  if (power == null) return COMBAT_STRIKE_BANDS.medium;
  if (power <= 1) return COMBAT_STRIKE_BANDS.light;
  if (power <= 3) return COMBAT_STRIKE_BANDS.medium;
  if (power <= 7) return COMBAT_STRIKE_BANDS.heavy;
  return COMBAT_STRIKE_BANDS.colossal;
}

/**
 * The band for `event`, read from the state BEFORE its batch: only combat
 * `DamageDealt` has one, and only when the caller supplied that state. Callers
 * with no pre-event state (tests, previews) keep today's fixed slam.
 */
export function combatStrikeBandForEvent(
  event: AnimationEvent,
  preEventState: GameState | null | undefined,
): CombatStrikeBand | null {
  if (!preEventState || event.type !== "DamageDealt" || !event.data.is_combat) return null;
  return combatStrikeBandForPower(preEventState.objects[String(event.data.source_id)]?.power);
}

/** How far past its impact a strike's step must reach, so the hit's own cues
 *  (scheduled on the step) are never cancelled by a short combat pacing. */
const STRIKE_SETTLE_FLOOR_MS = 80;

/**
 * A strike step's duration before pace. `pacedBaseMs` is the base duration under
 * the combat pacing setting. The card follows the strike band's flight and
 * return at the presentation pace, so the beat must cover the whole swing.
 */
export function combatStrikeStepMs(band: CombatStrikeBand, pacedBaseMs: number): number {
  const swingAndSettleMs = band.flightMs + Math.max(band.returnMs, STRIKE_SETTLE_FLOOR_MS);
  return Math.max(pacedBaseMs + combatStrikeDurationBonusMs(band), swingAndSettleMs);
}

/** The extra step duration a band adds, before pace: how much longer its
 *  flight and return run than the fixed `CARD_SLAM_TOTAL_MS` slam. */
export function combatStrikeDurationBonusMs(band: CombatStrikeBand): number {
  return band.flightMs + band.returnMs - CARD_SLAM_TOTAL_MS;
}
