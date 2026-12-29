import { cancelFrame, frame, useReducedMotion, type Transition } from "framer-motion";
import { useLayoutEffect, useRef, useState, type CSSProperties } from "react";

import { springAtSpeed } from "../../animation/cardCarry.ts";
import { HAND_PLAY_THRESHOLD_PX } from "../../game/cardGesture/release.ts";
import { GAME_Z } from "../../constants/ui.ts";
import type { CardGestureBindings } from "../../hooks/useCardGesture.ts";
import type { GameMode } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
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
/** The slim player hand absorbs its width budget through overlap, past the
 *  profile's own 0.8, and shrinks a card once each card after the first would
 *  get less than this strip. The strips go narrower only past the smallest
 *  face, rather than let the fan leave its lane. */
export const HAND_SLIM_MIN_SPACING_PX = 2;
/** Raises, straightens and grows a card under the pointer, and brings it back.
 *  One spring for all three and both ways: a card the pointer leaves halfway
 *  turns round from the speed it has. Damped enough never to overshoot. */
export const SLIM_HAND_SPRING = { stiffness: 400, damping: 40 };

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

/** The viewer's sort and filter organize their own hand. A watched hand shows every card, in its player's order. */
export function handOrganization(
  sort: SortKey, filter: FilterKey, gameMode: GameMode | null,
): { sort: SortKey; filter: FilterKey } {
  return gameMode === "spectate" ? { sort: "none", filter: "none" } : { sort, filter };
}

export function drawerOrderIsEditable(sort: SortKey, filter: FilterKey, displayedCount: number, gameMode: GameMode | null): boolean {
  // A watcher moves nobody's cards.
  return gameMode !== "spectate" && sort === "none" && filter === "none" && displayedCount > 1;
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

/** A tilted card's upper corner rises above its unrotated top. In landscape
 *  compensate for that rise so the tallest corner respects the peek depth. */
export function slimHandRestingY(drop: number, width: number, rotation: number): number {
  if (drop <= 0) return drop; // Portrait already clears the full rotated fan.
  const radians = Math.abs(rotation) * Math.PI / 180;
  return drop + width / 2 * (Math.sin(radians) - HAND_CARD_HEIGHT_SCALE * (1 - Math.cos(radians)));
}

/** How much of the fan's arc the slim hand keeps: the arc may rise at most a fifth of a card. */
export function slimHandArcRatio(maxArc: number, cardWidth: number): number {
  return maxArc > 0 ? Math.min(1, cardWidth * HAND_CARD_HEIGHT_SCALE * 0.2 / maxArc) : 1;
}

/** How far the expanded slim hand lifts every resting card (a click on its empty
 *  space raises it, the pointer leaving lowers it). */
export const SLIM_HAND_RAISE_PX = 50;

/** Where one resting card of the slim fan stands: the single source for the hand
 *  itself and for anything that has to land on a card before the hand paints it
 *  (a draw's flight). `peek` is the measured probe: its width is the card width
 *  and `drop` the rest of the card below the strip; `fanRaise` is the hand's own
 *  raise (0, or -SLIM_HAND_RAISE_PX while it is expanded). */
export function slimHandRestingPose(
  fan: { arc: (index: number) => number; rotation: (index: number) => number },
  position: number,
  peek: { drop: number; width: number },
  fanRaise = 0,
): { restingY: number; arcOffset: number; rotation: number; y: number } {
  const rotation = fan.rotation(position);
  const restingY = slimHandRestingY(peek.drop, peek.width, rotation);
  const arcOffset = fan.arc(position) * slimHandArcRatio(fan.arc(0), peek.width);
  return {
    restingY,
    arcOffset,
    rotation: slimHandCardRotation(rotation, false),
    y: slimHandCardY(fanRaise, restingY, arcOffset, "resting"),
  };
}

/** Upright while the pointer, the selection or a drag holds it; otherwise the
 *  fan's resting tilt. */
/** The carried face draws the fan tilt, so a slim card's straighten goes through
 *  the carry. The tilt is held while the card is dragged: the carry straightens
 *  it from the tilt it lifted with, and a new one would undo that. */
export function useHeldTilt(tilt: number, dragging: boolean): number {
  const held = useRef(tilt);
  if (!dragging) held.current = tilt;
  return held.current;
}

/** `resting`, one drawn frame later while cards move.
 *
 *  A rest places the hold patch and opens the zoom, which can take longer than a
 *  frame. Motion counts that time towards a movement started with it, and takes a
 *  card still on its way for standing still. Starting after the frame that shows
 *  that work, a card leaves from where it is, at the speed it has. */
export function useLiftAfterFrame(resting: boolean): boolean {
  const reduced = useReducedMotion();
  const moves = usePreferencesStore((s) => s.animationSpeedMultiplier > 0) && reduced !== true;
  const [lifted, setLifted] = useState(resting);
  useLayoutEffect(() => {
    if (lifted === resting) return;
    const follow = () => setLifted(resting);
    if (!moves) {
      follow();
      return;
    }
    frame.postRender(follow);
    return () => cancelFrame(follow);
  }, [lifted, resting, moves]);
  return moves ? lifted : resting;
}

/** Hold Motion's declarative Y target while drag and return own the
 * transform. Dropping a hover on lift changes the eventual home, but
 * animating that change immediately would pull against the pointer. */
export function useFanAnimationY(y: number, gesture: Pick<CardGestureBindings, "phase">): number {
  const target = useRef(y);
  if (gesture.phase === "Idle") target.current = y;
  return target.current;
}

export function slimHandCardRotation(rotation: number, active: boolean): number {
  return active ? 0 : rotation;
}

/** How far a selected card rises clear of the fan, and how much further a
 *  hovered one goes. */
const SLIM_HAND_SELECTED_LIFT_PX = 28;
const SLIM_HAND_HOVER_EXTRA_PX = 8;

export type SlimHandCardPose = "resting" | "selected" | "lifted";

/** One card's Y for its resting, selected or hover-lifted pose: the expanded
 *  hand's raise, the fan arc, and — for the raised poses — the card's own
 *  resting Y. That last term is what portrait cards need: their resting Y is
 *  the negative clearance, so a raised pose computed from the offsets alone
 *  lands the card `-restingY` px off. The resting animation and the gesture's
 *  spring home both read this one value so they cannot disagree. */
export function slimHandCardY(
  fanRaise: number,
  restingY: number,
  arcOffset: number,
  pose: SlimHandCardPose,
): number {
  if (pose === "resting") return fanRaise + restingY + arcOffset;
  const selected = fanRaise + Math.min(0, restingY) - arcOffset - SLIM_HAND_SELECTED_LIFT_PX;
  return pose === "lifted" ? selected - SLIM_HAND_HOVER_EXTRA_PX : selected;
}

/** Motion for one slim fan card. Once the pointer has visited it (or it is
 *  active), it moves on `SLIM_HAND_SPRING`. A card still dealing in keeps its
 *  0.25s so the stagger reads unchanged; reduced motion stays instant. */
export function slimHandCardTransition(
  active: boolean,
  visited: boolean,
  reduceMotion: boolean | null,
  speed = 1,
): Transition {
  if (reduceMotion) return { duration: 0, layout: { duration: 0, delay: 0 } };
  if (!visited && !active) return { duration: 0.25 * speed, layout: { duration: 0.15 * speed, delay: 0 } };
  return {
    ...springAtSpeed(SLIM_HAND_SPRING, speed),
    opacity: { duration: 0.12 * speed },
    layout: { duration: 0.15 * speed, delay: 0 },
  };
}

/** A leaving card is shown until this is over, so it does not wait for the
 *  spring's slow end. */
export function slimHandCardExit(moves: boolean, speed: number) {
  return { opacity: 0, scale: 0.8, transition: moves ? { duration: 0.33 * speed, ease: "easeOut" as const } : { duration: 0 } };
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

/** How far apart the search for a card's painted edge looks first: a hit test takes about 0.1 ms in a
 *  full game, and a card has three rows of up to its width. Only the tip of a tilted neighbour, or of a
 *  badge on it, can cover less of a row than this. A corner tilted by `a` covers `d * (tan a + cot a)`
 *  of the row `d` px inside its tip, at least 2 px for every one: 3 px or less only within 1.5 px of
 *  the tip. Another card's hold patch can taper anywhere: with one out, every pixel is looked at. */
const HOLD_PATCH_STEP_PX = 4;

/** A row this close to where a neighbour begins or ends is searched pixel by pixel. */
const HOLD_PATCH_TIP_PX = 2;
/** Its corners are round (`hand-fan-radius`), so the painted tip lies inside its box, by at most this
 *  share of the card's width for a tilt of up to 25 degrees. */
const HOLD_PATCH_TIP_ROUNDING = 0.02;

/** Whether something may cover only a sliver of the row at `y`, by where the other cards of the fan
 *  and their badges begin and end, tilt included. */
function sliverTest(card: HTMLElement, reach: number): (y: number) => boolean {
  if (document.querySelector("[data-hand-hold-patch]")) return () => true;
  const near = HOLD_PATCH_TIP_PX + reach * HOLD_PATCH_TIP_ROUNDING;
  const tips = Array.from(document.querySelectorAll("[data-hand-card], [data-zone-fan-card], [data-companion-fan-card]"))
    // A leaving card is painted out of the way and the page's hit test never finds it.
    .filter((other) => other !== card && !other.closest("[inert]"))
    .flatMap((other) => [other.querySelector("[data-card-carry]") ?? other, ...other.querySelectorAll("[data-fan-badge]")])
    .flatMap((part) => {
      const { top, bottom } = part.getBoundingClientRect();
      return [top, bottom];
    });
  return (y) => tips.some((tip) => Math.abs(tip - y) <= near);
}

/** The run of `card` that the page shows on one row, around `start`, in layer
 *  coordinates; null when another element is on top there. */
function paintedRun(
  card: HTMLElement,
  originX: number,
  start: number,
  y: number,
  reach: number,
  mayBeSliver: (y: number) => boolean,
): [number, number] | null {
  const paints = (at: number) => card.contains(document.elementFromPoint(originX + at, y));
  if (!paints(start)) return null;
  // Short steps, then halving inside the last one: a hit test for every pixel of
  // every row held up the first frame of the lift.
  const step = mayBeSliver(y) ? 1 : HOLD_PATCH_STEP_PX;
  const edge = (direction: 1 | -1) => {
    const end = Math.ceil(reach) + 1;
    let shown = 0;
    let beyond = Math.min(end, step);
    while (beyond < end && paints(start + direction * beyond)) {
      shown = beyond;
      beyond = Math.min(end, beyond + step);
    }
    while (beyond - shown > 1) {
      const middle = (shown + beyond) >> 1;
      if (paints(start + direction * middle)) shown = middle;
      else beyond = middle;
    }
    return start + direction * shown;
  };
  return [edge(-1), edge(1) + 1];
}

/** The card's painted run at the pointer's height and just above the bar. */
function paintedShape(
  card: HTMLElement,
  originX: number,
  x: number,
  upperY: number,
  lowerY: number,
  reach: number,
  stripCenter: number,
) {
  const mayBeSliver = sliverTest(card, reach);
  const upper = paintedRun(card, originX, x, upperY, reach, mayBeSliver);
  if (!upper) return null;
  // Near a tilted edge the pointer's column can leave the card lower down.
  const lower = paintedRun(card, originX, x, lowerY, reach, mayBeSliver)
    ?? paintedRun(card, originX, stripCenter, lowerY, reach, mayBeSliver)
    ?? paintedRun(card, originX, (upper[0] + upper[1]) / 2, lowerY, reach, mayBeSliver)
    ?? upper;
  // Above the next card's top edge the full face can be visible. That
  // upper run cannot define the shared edge below it. Project the edge
  // seen halfway down and at the bar back up to the pointer row.
  if (lowerY > upperY && upper[1] > lower[1]) {
    const middle = paintedRun(card, originX, (lower[0] + lower[1]) / 2, (upperY + lowerY) / 2, reach, mayBeSliver);
    if (middle) upper[1] = Math.min(upper[1], 2 * middle[1] - lower[1]);
  }
  return { upper, lower, upperY, lowerY };
}

/** The one transparent strip that keeps a lifted card under the pointer.
 *
 *  It is positioned in the CARD LAYER's coordinates (the layer is untransformed
 *  in the slim hand), so it does not move when the card lifts and straightens:
 *  the pointer stays on it throughout the lift. It covers exactly the card's
 *  own RESTING exposed strip in those coordinates — from `offsetLeft` (the
 *  card's negative fan margin when the card before it covers it) to the left
 *  edge of the NEXT card, which is the strip's width minus that neighbour's own
 *  negative margin. A last card has no card after it and stays fully exposed.
 *  Anchoring it to the strip, not the pointer, is what hands a press just past
 *  the strip to the neighbour instead of swallowing its click and drag; it is
 *  widened only enough to contain the pointer that started the rest, and ends
 *  at the player bar's top so it never takes a click meant for the bar. */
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
  let next = card?.parentElement?.nextElementSibling;
  // A leaving card covers nothing: the one after it moves up.
  while (next?.hasAttribute("inert")) next = next.nextElementSibling;
  const covering = next?.querySelector<HTMLElement>("[data-hand-card], [data-zone-fan-card], [data-fan-edge]") ?? null;
  const nextMargin = covering ? Number.parseFloat(getComputedStyle(covering).marginLeft) || 0 : 0;
  const strip = cardWidth + Math.min(0, nextMargin);
  const cardLeft = card?.offsetLeft ?? 0;
  const x = point.x - layerRect.left;
  const top = point.y - HOLD_PATCH_ABOVE_PX;
  // A selected card stands clear of the bar, and under it the neighbours show
  // their own strips: the patch ends where the card does.
  const cardBottom = card?.getBoundingClientRect().bottom ?? 0;
  const floor = cardBottom > point.y ? Math.min(bar.top, cardBottom) : bar.top;
  const height = floor - top;
  if (!(height > 0)) return undefined;
  // A tilted card's painted edges are not its upright box. The hovered card has
  // not lifted yet, so ask the page what it paints at the pointer and at the bar;
  // clip against the next card even when it begins below the pointer.
  const painted = card && typeof document.elementFromPoint === "function"
    ? paintedShape(card, layerRect.left, x, point.y, floor - 2, cardWidth, cardLeft + strip / 2)
    : null;
  if (painted) {
    const edgeAt = (y: number, side: 0 | 1) => {
      const { upper, lower, upperY, lowerY } = painted;
      const share = lowerY > upperY ? (y - upperY) / (lowerY - upperY) : 0;
      return upper[side] + (lower[side] - upper[side]) * share;
    };
    // The projected seam can cross the tilted tip that started the
    // hover. Retain that point only in the top few pixels, then follow
    // the shared edge. Keep each row ordered even at a sharp corner.
    const join = Math.min(height, HOLD_PATCH_ABOVE_PX + 1);
    const row = (dy: number, keepPoint: boolean) => {
      const end = edgeAt(top + dy, 1);
      const start = Math.min(end, edgeAt(top + dy, 0));
      return keepPoint ? [Math.min(start, x - 1), Math.max(end, x + 1)] : [start, end];
    };
    const [a, b] = row(0, true);
    const [c, d] = row(join, true);
    const [e, f] = row(join, false);
    const [g, h] = row(height, false);
    const left = Math.min(a, c, e, g);
    const vertices = [[a, 0], [b, 0], [d, join], [f, join], [h, height], [g, height], [e, join], [c, join]];
    return {
      left,
      top: top - layerRect.top,
      width: Math.max(b, d, f, h) - left,
      height,
      clipPath: `polygon(${vertices.map(([px, py]) => `${px - left}px ${py}px`).join(", ")})`,
    };
  }
  // Nothing to hit-test against: the upright strip, widened to the pointer.
  const left = Math.min(cardLeft, x - 2);
  const right = Math.max(cardLeft + strip, x + 2);
  return {
    left,
    top: top - layerRect.top,
    width: right - left,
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
  /** How far an expanded slim hand lifts its cards above their resting spot. */
  raise = 0,
  /** The highest a drag may wander and still be a sideways one
   *  (`handDragCeiling`). A hover or selection lifts the face above the band, so
   *  a grab up there has to stay inside the hand. */
  ceiling = Infinity,
): { left: number; right: number; top: number; bottom: number } {
  return {
    left: bounds.left,
    right: bounds.right,
    // Portrait's peek is the whole card plus its tilted corners: clamp to the
    // box instead of letting the band start above it. The raise is applied
    // after that clamp, so the band reaches the lifted cards even when the
    // resting peek already covers the whole box.
    top: slimBar ? Math.min(ceiling, Math.max(bounds.top, bounds.bottom - peek) - raise) : bounds.top,
    bottom: bounds.bottom,
  };
}

/** The highest a drag may wander and still be a sideways one: the play line, so
 *  every rise too short to play can still reorder. */
export function handDragCeiling(pointY: number, offsetY: number): number {
  // The threshold is an upward offset, so it is negative.
  return pointY - offsetY + HAND_PLAY_THRESHOLD_PX;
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
  const geometry = fanGeometry(totalCards, cardWidthVar, slimBar ? "slim" : "wide");
  const maxOverlap = Number(Math.max(HAND_MAX_OVERLAP, profileOverlap(totalCards)).toFixed(4));
  // Tighten spacing within the same budget that caps the card widths: each run
  // takes one whole card, and the rest share what is left. The slim hand has no
  // profile clamp: it tightens as far as the budget needs, its card-width cap
  // keeping a strip per card (`playerHandFanSizingStyle`).
  const runs = slimBar ? 1 : sections;
  const overlapFloor = slimBar
    ? `calc(var(${cardWidthVar}) * -1)`
    : `calc(var(${cardWidthVar}) * -${maxOverlap})`;
  // The slim fan's end cards are tilted, so their painted corners reach past
  // their layout boxes. Full-size cards fill the whole budget, so hold that
  // much back or the last card ends up under the action rail.
  const reserved = slimBar
    ? `var(${cardWidthVar}) * ${slimHandEndsWidth(geometry.rotation(0))}`
    : `var(${cardWidthVar})${sections > 1 ? ` * ${sections}` : ""}`;
  // Under the docked bar a resting card gives up at most a tenth of its width, so every card shows its name and
  // cost; the budget still tightens it where it must.
  const preferred = slimBar ? `calc(var(${cardWidthVar}) * -0.1)` : geometry.overlap;
  const overlap = cardWidthVar === "--hand-card-w" && totalCards > runs
    ? `calc(max(${overlapFloor}, min(${preferred}, calc((${HAND_FAN_WIDTH_BUDGET} - ${reserved}) / ${totalCards - runs} - var(${cardWidthVar})))))`
    : geometry.overlap;
  return {
    ...geometry,
    overlap,
    arc: (index: number) => geometry.arc(index) * verticalScale,
  };
}

/** A slim fan's painted width in card widths, apart from the spacing between
 *  its cards: one whole card plus the tilt of both end cards. */
function slimHandEndsWidth(rotation: number): string {
  return (1 + 2 * slimHandTiltOverhang(rotation).x).toFixed(4);
}

/** Preserve the normal responsive hand-card size until the complete wide fan
 *  would exceed the width budget, then shrink cards just enough to fit. The
 *  slim hand tightens its overlap first (`handFanGeometry`), so its card shrinks
 *  only when one card plus a minimum strip for every other card still cannot
 *  fit the budget. */
export function playerHandFanSizingStyle(
  totalCards: number,
  sections = 1,
  slimBar = false,
): CSSProperties {
  const cardWidth = "calc(var(--card-w) * var(--hand-card-scale))";
  if (slimBar) {
    const rotation = fanGeometry(totalCards, "--hand-card-w", "slim").rotation(0);
    const spacing = (totalCards - 1) * HAND_SLIM_MIN_SPACING_PX;
    const fitCap = totalCards > 1
      ? `, max(1.5rem, calc((${HAND_FAN_WIDTH_BUDGET} - ${spacing}px) / ${slimHandEndsWidth(rotation)}))`
      : "";
    return {
      "--hand-card-w": `min(${cardWidth}, var(--hand-card-viewport-cap, ${cardWidth})${fitCap})`,
      "--hand-card-h": `calc(var(--hand-card-w) * ${HAND_CARD_HEIGHT_SCALE})`,
    } as CSSProperties;
  }
  // Each seam between runs gives back the overlap the profile would have taken.
  const spread = spreadFactor(totalCards, "wide") + Math.max(0, sections - 1) * profileOverlap(totalCards);
  const widthCap = `calc(${HAND_FAN_WIDTH_BUDGET} / ${spread.toFixed(2)})`;
  return {
    "--hand-card-w": `min(${cardWidth}, ${widthCap})`,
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
