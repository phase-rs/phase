import type { CSSProperties } from "react";

import { fanGeometry, spreadFactor } from "../card/fanGeometry.ts";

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
/** The slim player hand never shrinks a card for hand size: its fan absorbs the
 *  width budget through overlap instead, past the profile's own 0.8. One
 *  positive spacing is the floor below which the runs would collapse onto each
 *  other and the last cards would have no strip left to take a pointer. */
export const HAND_SLIM_MIN_SPACING_PX = 2;
/** Lift/straighten a card quickly; ease it back into the fan more slowly. */
const SLIM_HAND_LIFT_S = 0.12;
const SLIM_HAND_SETTLE_S = 0.33;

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

/** A tilted card's upper corner rises above its unrotated top. In landscape
 *  compensate for that rise so the tallest corner respects the peek depth. */
export function slimHandRestingY(drop: number, width: number, rotation: number): number {
  if (drop <= 0) return drop; // Portrait already clears the full rotated fan.
  const radians = Math.abs(rotation) * Math.PI / 180;
  return drop + width / 2 * (Math.sin(radians) - HAND_CARD_HEIGHT_SCALE * (1 - Math.cos(radians)));
}

/** Upright while the pointer, the selection or a drag holds it; otherwise the
 *  fan's resting tilt. */
export function slimHandCardRotation(rotation: number, active: boolean): number {
  return active ? 0 : rotation;
}

/** Motion for one slim fan card. Once the pointer has visited it (or it is
 *  active), lifting and straightening take 0.12s and settling back 0.33s, both
 *  ease-out. A card still dealing in keeps its 0.25s so the stagger reads
 *  unchanged; reduced motion stays instant. */
export function slimHandCardTransition(
  active: boolean,
  visited: boolean,
  reduceMotion: boolean | null,
): { duration: number; ease?: "easeOut"; layout: { duration: number; delay: number } } {
  if (reduceMotion) return { duration: 0, layout: { duration: 0, delay: 0 } };
  if (!visited && !active) return { duration: 0.25, layout: { duration: 0.15, delay: 0 } };
  return {
    duration: active ? SLIM_HAND_LIFT_S : SLIM_HAND_SETTLE_S,
    ease: "easeOut",
    layout: { duration: 0.15, delay: 0 },
  };
}

/** Extra half-extent, as a fraction of the card WIDTH, that a rotated card's
 *  painted box reaches past its upright layout box on each side. The slim fan's
 *  end cards are tilted, so `handFanGeometry` holds this much of the width
 *  budget back or their corners paint under the action rail. */
export function slimHandTiltOverhang(rotation: number): { x: number; y: number } {
  const radians = Math.abs(rotation) * Math.PI / 180;
  const sin = Math.sin(radians);
  const cos = Math.cos(radians);
  return {
    x: 0.5 * (cos - 1) + (HAND_CARD_HEIGHT_SCALE / 2) * sin,
    y: 0.5 * sin + (HAND_CARD_HEIGHT_SCALE / 2) * (cos - 1),
  };
}

/** How far above the pointer the hold patch starts, so a 1px jitter upward
 *  stays on it. */
const HOLD_PATCH_ABOVE_PX = 4;

/** The one transparent strip that keeps a lifted card under the pointer.
 *
 *  It is positioned in the CARD LAYER's coordinates (the layer is untransformed
 *  in the slim hand), so it does not move when the card lifts and straightens:
 *  the pointer stays on it throughout the lift. It is centred on the pointer x,
 *  is as wide as the card's visible strip in the fan (floored at 24px and capped
 *  at the card), may reach past the upright face for a tilted corner, and ends
 *  at the player bar's top so it never takes a click meant for the bar.
 *
 *  A card's strip is its own negative fan margin when it has one. The first card
 *  of a run carries margin 0 because the NEXT card is the one pulled over it, so
 *  its strip must come from that neighbour's margin instead; using a whole card
 *  there would leave the patch covering the neighbour and swallow its click and
 *  drag. A lone card, or a fan whose cards do not overlap, keeps the full card. */
export function handHoldPatchGeometry(
  layer: Element,
  point: { x: number; y: number },
  card: HTMLElement | null,
): CSSProperties | undefined {
  const bar = document.querySelector("[data-player-bar-layout]")?.getBoundingClientRect();
  if (!bar) return undefined;
  const layerRect = layer.getBoundingClientRect();
  const cardWidth = card?.offsetWidth ?? layerRect.width;
  if (!(cardWidth > 0)) return undefined;
  const marginLeft = card ? Number.parseFloat(getComputedStyle(card).marginLeft) || 0 : 0;
  // A run's first card has no margin of its own: the card that covers it is the
  // next sibling layer's card, and its negative margin is the strip left visible.
  const covering = marginLeft < 0 || !card
    ? null
    : card.parentElement?.nextElementSibling?.querySelector<HTMLElement>(
        "[data-hand-card], [data-zone-fan-card], [data-fan-edge]",
      ) ?? null;
  const overlap = marginLeft < 0
    ? marginLeft
    : Math.min(0, (covering && Number.parseFloat(getComputedStyle(covering).marginLeft)) || 0);
  const strip = Math.min(cardWidth, Math.max(24, cardWidth + overlap));
  const top = point.y - HOLD_PATCH_ABOVE_PX;
  const height = bar.top - top;
  if (!(height > 0)) return undefined;
  return {
    left: point.x - layerRect.left - strip / 2,
    top: top - layerRect.top,
    width: strip,
    height,
  };
}

/** The part of the hand container a pointer can see, in viewport coordinates.
 *  The slim container is a whole card tall but the bar clips all but the peek
 *  above it, so a release in the hidden remainder is not "inside the hand" for
 *  the cast/reorder split. Keep the drag's arrow and its drop decision on this
 *  one band. */
export function handDropZone(
  bounds: { left: number; right: number; top: number; bottom: number },
  slimBar: boolean,
  peek: number,
): { left: number; right: number; top: number; bottom: number } {
  return {
    left: bounds.left,
    right: bounds.right,
    // Portrait's peek is the whole card plus its tilted corners: clamp to the
    // box instead of letting the band start above it.
    top: slimBar ? Math.max(bounds.top, bounds.bottom - peek) : bounds.top,
    bottom: bounds.bottom,
  };
}

/** Whether a drag point is over the hand's visible band. */
export function insideHandDropZone(
  zone: { left: number; right: number; top: number; bottom: number },
  x: number,
  y: number,
): boolean {
  return x >= zone.left && x <= zone.right && y >= zone.top && y <= zone.bottom;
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
   *  companion). The first card of each starts clear of the run before it — the
   *  slim hand excepted (see `slimBar`). */
  sections = 1,
  /** The slim player hand keeps every card at its base size, so the fan fits
   *  its budget entirely by tightening the overlap — past the 0.8 clamp. Its
   *  runs are one continuous hand: every seam tightens like any other pair, or
   *  a wing + hand + companion could not fit at all once cards stop shrinking. */
  slimBar = false,
) {
  const geometry = fanGeometry(totalCards, cardWidthVar, "wide");
  const maxOverlap = Number(Math.max(HAND_MAX_OVERLAP, profileOverlap(totalCards)).toFixed(4));
  // Tighten spacing within the same budget that caps the card widths: each run
  // takes one whole card, and the rest share what is left. The slim hand starts
  // from one positive strip instead of the profile clamp, so it can tighten as
  // far as the budget needs without ever collapsing the runs together.
  const runs = slimBar ? 1 : sections;
  const overlapFloor = slimBar
    ? `calc(var(${cardWidthVar}) * -1 + ${HAND_SLIM_MIN_SPACING_PX}px)`
    : `calc(var(${cardWidthVar}) * -${maxOverlap})`;
  // The slim fan's end cards are tilted, so their painted corners reach past
  // their layout boxes. Full-size cards fill the whole budget, so hold that
  // much back or the last card ends up under the action rail.
  const reserved = slimBar
    ? `var(${cardWidthVar}) * ${(1 + 2 * slimHandTiltOverhang(geometry.rotation(0)).x).toFixed(4)}`
    : `var(${cardWidthVar})${runs > 1 ? ` * ${runs}` : ""}`;
  const overlap = cardWidthVar === "--hand-card-w" && totalCards > runs
    ? `calc(max(${overlapFloor}, min(${geometry.overlap}, calc((${HAND_FAN_WIDTH_BUDGET} - ${reserved}) / ${totalCards - runs} - var(${cardWidthVar})))))`
    : geometry.overlap;
  return {
    ...geometry,
    overlap,
    arc: (index: number) => geometry.arc(index) * verticalScale,
  };
}

/** Preserve the normal responsive hand-card size until the complete wide fan
 *  would exceed the width budget, then shrink cards just enough to fit. The
 *  slim hand never shrinks: `handFanGeometry` tightens its overlap instead, so
 *  its card size depends only on the base card and the viewport height cap. */
export function playerHandFanSizingStyle(
  totalCards: number,
  sections = 1,
  slimBar = false,
): CSSProperties {
  const cardWidth = "calc(var(--card-w) * var(--hand-card-scale))";
  if (slimBar) {
    return {
      "--hand-card-w": `min(${cardWidth}, var(--hand-card-viewport-cap, ${cardWidth}))`,
      "--hand-card-h": `calc(var(--hand-card-w) * ${HAND_CARD_HEIGHT_SCALE})`,
    } as CSSProperties;
  }
  // Each seam between runs gives back the overlap the profile would have taken.
  const spread = spreadFactor(totalCards, "wide") + Math.max(0, sections - 1) * profileOverlap(totalCards);
  const widthCap = `calc(${HAND_FAN_WIDTH_BUDGET} / ${spread.toFixed(2)})`;
  return {
    "--hand-card-w": `min(calc(var(--card-w) * var(--hand-card-scale)), ${widthCap}, var(--hand-card-viewport-cap, ${widthCap}))`,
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
