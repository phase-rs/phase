import { useState, type CSSProperties } from "react";

import { GAME_Z } from "../../constants/ui.ts";
import type { CardGestureBindings } from "../../hooks/useCardGesture.ts";
import { fanGeometry, rotatedCardSize, spreadFactor } from "../card/fanGeometry.ts";

export function useFanCardLayer(
  { phase, refusing }: Pick<CardGestureBindings, "phase" | "refusing">,
  { position, slimBar, expanded, active = false, instantHover = false }: {
    position: number;
    slimBar: boolean;
    expanded: boolean;
    active?: boolean;
    instantHover?: boolean;
  },
) {
  const [hovered, setHovered] = useState(false);
  // A single writer owns z-index. Motion's hover and drag variants animate
  // pose only; their priorities must not override the gesture's paint layer.
  const resting = Math.min(
    position + (slimBar && expanded ? GAME_Z.handLifted : 0),
    GAME_Z.handReturn - 1,
  );
  // Once let go the card is on its way, into play or home: neither paints over the slim bar.
  const letGo = refusing || phase === "Cancelled" || phase === "Releasing";
  const lifted = active || (instantHover && hovered);
  const gestureLayer = slimBar ? (letGo ? GAME_Z.handReturn : GAME_Z.handDrag) : 9999;

  return {
    zIndex: phase === "Idle" ? (lifted ? GAME_Z.handActive : resting) : gestureLayer,
    // Tracked in every layout, so a hover that ends while the slim bar is up
    // does not come back when the layout changes.
    hoverHandlers: {
      onHoverStart: () => setHovered(true),
      onHoverEnd: () => setHovered(false),
    },
  };
}

/** Width one fan may occupy. The column publishes the free width between
 *  piles and controls into `--hand-fan-width-budget` (`gameLayout.ts`'s
 *  `fanWidth`, index.css's consumer) - CSS falls back to `92vw` where there
 *  is no column (standalone hands: gallery, previews). Sharing one variable
 *  keeps the fan's card-size cap in step with the hand row's insets without
 *  duplicating the arithmetic here. */
const HAND_FAN_WIDTH_BUDGET = "var(--hand-fan-width-budget, 92vw)";
/** The most of one card the next may be tightened to cover. A hand large
 *  enough that the fan's own profile covers more keeps the profile's figure:
 *  the card-width cap below is computed from it. */
const HAND_MAX_OVERLAP = 0.8;

export const HAND_TWEEN_SECONDS = 0.25;
export const HAND_STAGGER_SECONDS = 0.03;

/** Resting cards sit mostly below the viewport edge, matching Arena's shallow
 *  bottom ribbon while leaving the battlefield vertically unobstructed. */
export const HAND_FAN_RESTING_Y = 48;
export const HAND_FAN_HOVER_Y = 38;
export const HAND_CARD_HEIGHT_SCALE = 1.4;
export const OPPONENT_CARD_SCALE = 0.78;
const COMPACT_HEIGHT_VERTICAL_SCALE = 0.5;
/** Opponent cards render at 0.78x the base card while the standard hand renders
 *  at 1.4x. Scale the mirrored vertical depth by the same 0.78 / 1.4 ratio. */
export const OPPONENT_HAND_VERTICAL_SCALE = OPPONENT_CARD_SCALE / HAND_CARD_HEIGHT_SCALE;

export interface HandFanVerticalMetrics {
  arcScale: number;
  hoverY: number;
  restingY: number;
}

/** Short landscape viewports shrink cards to 75% of their normal size. Scale
 *  the fan's vertical offsets with them so the same proportional amount of each
 *  card remains visible instead of fixed pixel offsets swallowing the card. */
export function handFanVerticalMetrics(
  isCompactHeight: boolean,
  cardScale = 1,
): HandFanVerticalMetrics {
  const viewportScale = isCompactHeight ? COMPACT_HEIGHT_VERTICAL_SCALE : 1;
  const scale = viewportScale * cardScale;
  return {
    arcScale: scale,
    hoverY: HAND_FAN_HOVER_Y * scale,
    restingY: HAND_FAN_RESTING_Y * scale,
  };
}

/** How much of one card the wide profile has the next one cover. */
function profileOverlap(totalCards: number): number {
  return totalCards > 1 ? 1 - (spreadFactor(totalCards, "wide") - 1) / (totalCards - 1) : 0;
}

/** One authoritative wide, shallow geometry profile for both player and
 *  opponent hands on every viewport. Mobile still uses its drawer for the
 *  local player's interaction surface. */
export function handFanGeometry(
  totalCards: number,
  cardWidthVar = "--hand-card-w",
  verticalScale = 1,
  /** Separately seated runs in the row (exile wing, hand, graveyard wing,
   *  companion). The first card of each starts clear of the run before it. */
  sections = 1,
) {
  const geometry = fanGeometry(totalCards, cardWidthVar, "wide");
  const maxOverlap = maximumOverlap(totalCards);
  const edge = edgeReserve(totalCards);
  // Tighten spacing within the same budget that caps the card widths: each run
  // takes one whole card, and the rest share what is left.
  const overlap = cardWidthVar === "--hand-card-w" && totalCards > sections
    ? `calc(max(calc(var(${cardWidthVar}) * -${maxOverlap}), min(${geometry.overlap}, calc((${HAND_FAN_WIDTH_BUDGET} - var(${cardWidthVar}) * ${sections + edge}) / ${totalCards - sections} - var(${cardWidthVar})))))`
    : geometry.overlap;
  return {
    ...geometry,
    overlap,
    arc: (index: number) => geometry.arc(index) * verticalScale,
  };
}

function maximumOverlap(count: number): number {
  return Number(Math.max(HAND_MAX_OVERLAP, profileOverlap(count)).toFixed(4));
}

function edgeReserve(count: number): number {
  const edge = fanGeometry(count, "--hand-card-w", "wide").rotation(0);
  return rotatedCardSize(1, HAND_CARD_HEIGHT_SCALE, edge, 1.08).width - 1;
}

/** Include both outside corners, not just the distance between layout boxes.
 * The edge cards have the largest tilt. A lifted edge grows about its centre. */
export function paintedSpread(totalCards: number, sections: number): number {
  const spread = spreadFactor(totalCards, "wide") + Math.max(0, sections - 1) * profileOverlap(totalCards);
  return spread + edgeReserve(totalCards);
}

/** Distance above the untransformed top edge (negative when all the cards
 * sit below it). The card with the most tilt need not be the highest card. */
export function handFanReach(
  count: number,
  width: number,
  height: number,
  compact: boolean,
  expanded: boolean,
  pose: "resting" | "hover" | "lifted",
): number {
  if (!count) return 0;
  const metrics = handFanVerticalMetrics(compact);
  const fan = handFanGeometry(count, "--hand-card-w", metrics.arcScale);
  let reach = -Infinity;
  for (let index = 0; index < count; index++) {
    const arc = fan.arc(index);
    const y = pose === "lifted" ? -arc - 36 : (pose === "hover" ? metrics.hoverY : metrics.restingY) + arc;
    const box = rotatedCardSize(width, height, fan.rotation(index), pose === "resting" ? 1 : 1.08);
    reach = Math.max(reach, (box.height - height) / 2 - y);
  }
  return reach + (expanded ? 50 : 0);
}

export interface HandDemand {
  count: number;
  cardHeight: number;
  reach: number;
  organizer: boolean;
}

/** Preserve the responsive card size until the painted fan exceeds its slot. */
export function playerHandFanSizingStyle(totalCards: number, sections = 1): CSSProperties {
  const spread = paintedSpread(totalCards, sections);
  // Keep the wide profile's face size as the rail grows. The actual slot
  // still caps the tightest fan, including seams and both lifted corners.
  const tight = spread - Math.max(0, totalCards - sections) * (maximumOverlap(totalCards) - profileOverlap(totalCards));
  const preferred = `calc((${HAND_FAN_WIDTH_BUDGET} + var(--hand-fan-tightening, 0px)) / ${Math.ceil(spread * 1000) / 1000})`;
  const profile = spread - edgeReserve(totalCards);
  const widthCap = `min(${preferred}, calc(${HAND_FAN_WIDTH_BUDGET} / ${Math.ceil(tight * 1000) / 1000}), calc(var(--hand-profile-width, 100vw) / ${profile.toFixed(2)}))`;
  return {
    "--hand-card-w": `min(calc(var(--card-w) * var(--hand-card-scale)), ${widthCap})`,
    "--hand-card-h": `calc(var(--hand-card-w) * ${HAND_CARD_HEIGHT_SCALE})`,
  } as CSSProperties;
}

/** The mirrored opponent surface's card size, in the same custom properties
 *  its fan measures with. Sized by the base card, not the hand's responsive
 *  budget. */
export function opponentHandFanSizingStyle(): CSSProperties {
  return {
    "--opponent-hand-card-w": `calc(var(--card-w) * ${OPPONENT_CARD_SCALE})`,
    "--opponent-hand-card-h": `calc(var(--card-h) * ${OPPONENT_CARD_SCALE})`,
  } as CSSProperties;
}
