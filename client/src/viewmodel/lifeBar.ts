import type { LifeTier } from "../adapter/types.ts";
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

/**
 * Class names per engine tier. The engine decides the tier against the seat's
 * starting total (`LifeProjection::of`); only the colours are chosen here.
 */
export const LIFE_TIER_TEXT_CLASS: Record<LifeTier, string> = {
  High: "text-green-400",
  Mid: "text-yellow-400",
  Low: "text-red-400",
};

export const LIFE_TIER_BAR_CLASS: Record<LifeTier, string> = {
  High: "bg-green-400",
  Mid: "bg-yellow-400",
  Low: "bg-red-400",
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
 * The bar for one seat, or null when the engine published none (an `∞` total, a
 * seat with no life total, or a wire path without projections).
 */
export function lifeBarModel(readout: LifeReadout): LifeBarModel | null {
  if (readout.magnitude !== "Finite" || !readout.projection?.bar) return null;

  const { tier } = readout.projection;
  const { starting, filled, layer, layer_filled, surplus } = readout.projection.bar;
  const fillPercent = (filled / starting) * 100;
  const overColor = layer > 0 ? LIFE_LAYER_COLORS[layer - 1] : null;

  return {
    fillPercent,
    ghostPercent: fillPercent,
    // One tier colours both: above the starting total it is `High`, as the
    // full base is, and at or below it the base fill is the total itself.
    baseClass: LIFE_TIER_BAR_CLASS[tier],
    layer,
    overPercent: layer > 0 ? (layer_filled / starting) * 100 : 0,
    overColor,
    underPercent: layer > 1 ? 100 : 0,
    underColor: layer > 1 ? LIFE_LAYER_COLORS[layer - 2] : null,
    numberColorHex: surplus > 0 ? overColor : null,
    numberClassName: LIFE_TIER_TEXT_CLASS[tier],
    surplus,
  };
}
