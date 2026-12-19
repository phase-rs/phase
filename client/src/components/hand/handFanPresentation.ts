import { useState, type CSSProperties } from "react";

import { GAME_Z } from "../../constants/ui.ts";
import type { CardGestureBindings } from "../../hooks/useCardGesture.ts";
import { fanGeometry, spreadFactor } from "../card/fanGeometry.ts";
import type { FilterKey, SortKey } from "../modal/cardChoice/gridSelection.ts";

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

/** Width one fan may occupy. CSS owns the value: `92vw` everywhere except on
 *  desktop, where `--hand-fan-width-budget` is the viewport minus the corner
 *  column's reserve and the pile cluster's reserve (floored so the cards stay
 *  usable). Sharing one variable keeps the fan's card-size cap in step with the
 *  hand row's insets without duplicating the arithmetic here. */
const HAND_FAN_WIDTH_BUDGET = "var(--hand-fan-width-budget, 92vw)";
/** The most of one card the next may be tightened to cover. A hand large
 *  enough that the fan's own profile covers more keeps the profile's figure:
 *  the card-width cap below is computed from it. */
const HAND_MAX_OVERLAP = 0.8;

/** Resting cards sit mostly below the viewport edge, matching Arena's shallow
 *  bottom ribbon while leaving the battlefield vertically unobstructed. */
export const HAND_FAN_RESTING_Y = 48;
export const HAND_FAN_HOVER_Y = 38;
export const HAND_CARD_HEIGHT_SCALE = 1.4;
export const OPPONENT_CARD_SCALE = 0.78;
const COMPACT_HEIGHT_VERTICAL_SCALE = 0.5;
/** Opponent cards render at 0.78x the base card while the standard hand renders
 *  at 1.4x. Scale the mirrored vertical depth by the same 0.78 / 1.4 ratio. */
/** An opponent's hand names its size beside the fan once it is larger than the fan reads at a glance. */
/** An opponent's resting cards are turned a half turn, so the art sits as their side of the table sees it.
 *  A card flying into that hand turns the same way, or its art flips as it lands. */
export const OPPONENT_CARD_TURN = "rotate(180deg)";

export const opponentHandShowsCount = (cardCount: number) => cardCount > 5;
export const OPPONENT_HAND_COUNT_BADGE_CLASS =
  "ml-2 rounded bg-gray-700 px-1.5 py-0.5 text-xs font-medium text-gray-300";

export const OPPONENT_HAND_VERTICAL_SCALE = OPPONENT_CARD_SCALE / HAND_CARD_HEIGHT_SCALE;
export const MULLIGAN_REVIEW_OVERLAP = "clamp(-26px, -3vw, -16px)";
/** Shared by the drawer's button and its inert draw destination. */
export const DRAWER_CARD_BOX_CLASS = "aspect-[5/7] w-full";
export const DRAWER_REORDER_STRIP_CLASS = "mt-1 flex flex-wrap items-center justify-center gap-1";
export const DRAWER_REORDER_BUTTON_BOX_CLASS = "min-h-11 min-w-11";

export function drawerOrderIsEditable(sort: SortKey, filter: FilterKey, displayedCount: number): boolean {
  return sort === "none" && filter === "none" && displayedCount > 1;
}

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
  const maxOverlap = Number(Math.max(HAND_MAX_OVERLAP, profileOverlap(totalCards)).toFixed(4));
  // Tighten spacing within the same budget that caps the card widths: each run
  // takes one whole card, and the rest share what is left.
  const overlap = cardWidthVar === "--hand-card-w" && totalCards > sections
    ? `calc(max(calc(var(${cardWidthVar}) * -${maxOverlap}), min(${geometry.overlap}, calc((${HAND_FAN_WIDTH_BUDGET} - var(${cardWidthVar})${sections > 1 ? ` * ${sections}` : ""}) / ${totalCards - sections} - var(${cardWidthVar})))))`
    : geometry.overlap;
  return {
    ...geometry,
    overlap,
    arc: (index: number) => geometry.arc(index) * verticalScale,
  };
}

/** Preserve the normal responsive hand-card size until the complete wide fan
 *  would exceed the width budget, then shrink cards just enough to fit. */
export function playerHandFanSizingStyle(totalCards: number, sections = 1): CSSProperties {
  // Each seam between runs gives back the overlap the profile would have taken.
  const spread = spreadFactor(totalCards, "wide") + Math.max(0, sections - 1) * profileOverlap(totalCards);
  const widthCap = `calc(${HAND_FAN_WIDTH_BUDGET} / ${spread.toFixed(2)})`;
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
