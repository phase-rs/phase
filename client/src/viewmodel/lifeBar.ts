import type { GameState, PlayerId } from "../adapter/types.ts";
import type { LifeReadout } from "../hooks/useDisplayedLife.ts";

/**
 * One colour per further multiple of a seat's starting life: 2x, 3x … 10x.
 * Neighbouring layers sit far apart in hue or lightness, so the layer a bar
 * is on reads at a glance.
 */
export const LIFE_LAYER_COLORS = [
  "#a78bfa",
  "#22d3ee",
  "#e879f9",
  "#3b82f6",
  "#fb923c",
  "#14b8a6",
  "#f9a8d4",
  "#cbd5e1",
  "#fef3c7",
] as const;

/** The number of further multiples the bar can show (2x through 10x). */
export const LIFE_LAYER_COUNT = LIFE_LAYER_COLORS.length;

export type LifeTier = "high" | "mid" | "low";

/**
 * The single threshold authority for life colouring. `lifeTierClass` in
 * `hooks/useDisplayedLife.ts` delegates here so the readout, the bar and the
 * compact surfaces cannot drift apart.
 *
 * Mock-up `overview/life-bar.html` (`colour`): the tiers are fractions of the
 * seat's starting total, green above half, yellow above a quarter, red at or
 * below it. When the engine published no starting total (a wire path without
 * derived views) the same fractions of the classic 20 apply, so a number never
 * loses its colour.
 */
export function lifeTier(readout: LifeReadout, startingLife: number | null = null): LifeTier {
  if (readout.magnitude === "Unbounded") return "high";
  const start = startingLife !== null && startingLife > 0 ? startingLife : FALLBACK_STARTING_LIFE;
  if (readout.life > start / 2) return "high";
  return readout.life > start / 4 ? "mid" : "low";
}

/** The mock-up's own starting total, used only when the engine published none. */
const FALLBACK_STARTING_LIFE = 20;

export const LIFE_TIER_TEXT_CLASS: Record<LifeTier, string> = {
  high: "text-green-400",
  mid: "text-yellow-400",
  low: "text-red-400",
};

export const LIFE_TIER_BAR_CLASS: Record<LifeTier, string> = {
  high: "bg-green-400",
  mid: "bg-yellow-400",
  low: "bg-red-400",
};

export interface LifeBarModel {
  /** The current fill as a percentage of the starting total (0–100). */
  fillPercent: number;
  /**
   * The pale "just lost" slice. It tracks `fillPercent` but the CSS delays its
   * width transition, so a loss leaves the slice visible before it drains.
   */
  ghostPercent: number;
  /** Base fill colour, from the existing life tiers. */
  baseClass: string;
  /**
   * The current further multiple of the starting total (`1` for 2x), or `0`
   * at/below it. Callers use it to detect a layer change: a new layer must
   * never inherit the previous layer's width.
   */
  layer: number;
  /** Fraction of the current over-layer that is filled (0–100). */
  overPercent: number;
  /** Colour of the current over-layer, or null at/below the starting total. */
  overColor: string | null;
  /** The completed layer directly below the current one (0 or 100). */
  underPercent: number;
  underColor: string | null;
  /** Inline colour for the number above the starting total, else null. */
  numberColorHex: string | null;
  /** Existing life-tier text class (always safe to apply at/below the total). */
  numberClassName: string;
  /** Life above the starting total (0 at/below it). */
  surplus: number;
}

/**
 * The bar for one seat, or null when there is nothing to draw (an `∞` total or
 * an unknown starting total).
 */
export function lifeBarModel(
  readout: LifeReadout,
  startingLife: number | null,
): LifeBarModel | null {
  if (readout.magnitude !== "Finite") return null;
  if (startingLife === null || startingLife <= 0) return null;

  const life = readout.life;
  const fillPercent = Math.min(100, Math.max(0, (life / startingLife) * 100));

  // The mock-up's `layerOf`: the current further multiple, 1 for 2x. Capped at
  // the last layer so 10x and beyond stay full.
  const layer = Math.min(
    LIFE_LAYER_COUNT,
    Math.max(0, Math.ceil(life / startingLife) - 1),
  );
  const overColor = layer > 0 ? LIFE_LAYER_COLORS[layer - 1] : null;
  const overPercent =
    layer > 0
      ? Math.min(
          100,
          Math.max(0, ((life - layer * startingLife) / startingLife) * 100),
        )
      : 0;
  const underColor = layer > 1 ? LIFE_LAYER_COLORS[layer - 2] : null;

  return {
    fillPercent,
    ghostPercent: fillPercent,
    baseClass:
      LIFE_TIER_BAR_CLASS[
        lifeTier({ magnitude: "Finite", life: Math.min(life, startingLife) }, startingLife)
      ],
    layer,
    overPercent,
    overColor,
    underPercent: layer > 1 ? 100 : 0,
    underColor,
    numberColorHex: life > startingLife ? overColor : null,
    numberClassName: LIFE_TIER_TEXT_CLASS[lifeTier(readout, startingLife)],
    surplus: Math.max(0, life - startingLife),
  };
}

/**
 * The engine-published starting life one plate is drawn against, or null when
 * the engine published none.
 *
 * Authority: on a shared-life side, the `starting` total of the entry in
 * `DerivedViews::shared_life` whose `members` contains the seat — the sum of
 * the per-seat seeds, the same denominator the side's number belongs to.
 * Otherwise `DerivedViews::starting_life[seat]`, seeded by
 * `FormatConfig::starting_life_seeds` (`crates/engine/src/types/format.rs`) —
 * the same call `GameState::new` seeds `Player::life` from. Absent means no
 * bar: a seat with no life total (classic Horde) is omitted by the engine, and
 * so is a wire path that carries no derived views. Never fall back to
 * format-arithmetic here; the format rules live in the engine only.
 */
export function startingLifeForSeat(
  gameState: GameState | null | undefined,
  playerId: PlayerId,
): number | null {
  const derived = gameState?.derived;
  // CR 810.9a: a shared-life plate is drawn against the side's total, the same
  // denominator its number belongs to. Individual seats keep the per-seat seed.
  return derived?.shared_life
    ?.find((side) => side.members.includes(playerId))?.starting
    ?? derived?.starting_life?.[String(playerId)]
    ?? null;
}
