// ─── Where a pile's departing card comes to rest ───
// The card stops beside its pile, toward the middle of the table when that is
// free and otherwise on the freest side, small enough to fit. What it may not
// cover and what it should rather not cover are measured once, as it leaves;
// the way there counts as much as the spot itself.

import type { ObjectId } from "../../adapter/types.ts";
import type { PresentingBounds } from "../../utils/visibleRect.ts";
import type { CardPose } from "./cardVfx/cardAnchors.ts";

/** `hard` is never covered: the pile, combat, arrows, the stack, plates, hands
 *  and the action buttons. Any other card is only avoided. */
export interface SlideObstacle {
  box: PresentingBounds;
  hard: boolean;
  /** The pile itself and its count: the card leaves from over them, with the count drawn above it. */
  leftFrom?: true;
  /** Painted above the board, where the card would show in front of it. */
  above?: true;
}

/** The number that rides on the card, and the pile's own count, which it may not meet. */
export interface SlideNumber {
  at(pose: CardPose): PresentingBounds;
  count: PresentingBounds;
}

const REST_SCALES = [0.85, 0.65, 0.5] as const;
/** Along the side it leaves by, as fractions of the pile's extent there. */
const REST_SHIFTS = [0, 0.35, -0.35, 0.7, -0.7] as const;
const PILE_GAP_PX = 6;
const EDGE_GAP_PX = 4;
/** A spot this clear is taken at once; a sliver of a neighbour does not send the card elsewhere. */
const CLEAR_SHARE = 0.03;
/** Boxes are rounded and arrows sampled, so touching by a hair is not covering. */
const HARD_TOLERANCE = 0.002;
const PATH_STEPS = 24;
const ARROW_SAMPLE_PX = 8;
/** An arrow's dark edge and glow outside its line. */
const ARROW_EDGE_PX = 3;
/** Main's arrow heads, in line widths: at most this long, and this far to each side. */
const ARROW_HEAD_LENGTH = 8;
const ARROW_HEAD_HALF = 4;

export function overlapArea(a: PresentingBounds, b: PresentingBounds): number {
  return Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left))
    * Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top));
}

const areaOf = (box: PresentingBounds) => overlapArea(box, box);

function clipped(box: PresentingBounds, clip: PresentingBounds): PresentingBounds {
  return {
    left: Math.max(box.left, clip.left), right: Math.min(box.right, clip.right),
    top: Math.max(box.top, clip.top), bottom: Math.min(box.bottom, clip.bottom),
  };
}

function around(a: PresentingBounds, b: PresentingBounds): PresentingBounds {
  return {
    left: Math.min(a.left, b.left), right: Math.max(a.right, b.right),
    top: Math.min(a.top, b.top), bottom: Math.max(a.bottom, b.bottom),
  };
}

/** The upright box around a turned card. */
export function poseBox({ x, y, w, h, angleDeg }: CardPose): PresentingBounds {
  const turn = (angleDeg * Math.PI) / 180;
  const cos = Math.abs(Math.cos(turn));
  const sin = Math.abs(Math.sin(turn));
  const halfW = (cos * w + sin * h) / 2;
  const halfH = (sin * w + cos * h) / 2;
  return { left: x - halfW, right: x + halfW, top: y - halfH, bottom: y + halfH };
}

/** The card on its way, at a share of the distance. */
export function poseAlong(from: CardPose, to: CardPose, share: number): CardPose {
  const mix = (a: number, b: number) => a + (b - a) * share;
  return { x: mix(from.x, to.x), y: mix(from.y, to.y), w: mix(from.w, to.w), h: mix(from.h, to.h), angleDeg: from.angleDeg };
}

/** Whether the card, and its number from where it can show, cover nothing on
 *  the way that the pile did not already cover. */
function pathIsFree(from: CardPose, to: CardPose, hard: readonly PresentingBounds[], number?: SlideNumber): boolean {
  if (number && overlapArea(number.at(to), number.count) > 0) return false;
  const start = poseBox(from);
  let swept = around(start, poseBox(to));
  if (number) swept = around(swept, around(number.at(from), number.at(to)));
  const near = hard.filter((box) => overlapArea(box, swept) > 0);
  const covers = (box: PresentingBounds) => near.some((obstacle) =>
    overlapArea(box, obstacle) - overlapArea(clipped(box, start), obstacle) > areaOf(box) * HARD_TOLERANCE);
  let numberShows = number !== undefined;
  for (let step = PATH_STEPS; step > 0; step--) {
    const pose = poseAlong(from, to, step / PATH_STEPS);
    if (covers(poseBox(pose))) return false;
    if (!number || !numberShows) continue;
    const box = number.at(pose);
    if (overlapArea(box, number.count) > 0) numberShows = false;
    else if (covers(box)) return false;
  }
  return true;
}

/** The resting pose, or `null` when no spot beside the pile can be reached
 *  without covering something it may not. `towardTable` is 1 when the middle of
 *  the table lies below the pile and -1 when it lies above. */
export function pileSlideRest(
  from: CardPose,
  towardTable: 1 | -1,
  bounds: PresentingBounds,
  obstacles: readonly SlideObstacle[],
  number?: SlideNumber,
): CardPose | null {
  const pile = poseBox(from);
  const pileHalf = { x: (pile.right - pile.left) / 2, y: (pile.bottom - pile.top) / 2 };
  const inner = {
    left: bounds.left + EDGE_GAP_PX, right: bounds.right - EDGE_GAP_PX,
    top: bounds.top + EDGE_GAP_PX, bottom: bounds.bottom - EDGE_GAP_PX,
  };
  const inside = (box: PresentingBounds) => areaOf(box) - overlapArea(box, inner) <= areaOf(box) * HARD_TOLERANCE;
  const within = (value: number, half: number, low: number, high: number) =>
    Math.min(Math.max(value, low + half), Math.max(low + half, high - half));
  // A pile partly behind something above the board would have its card show in front of that at once.
  if (obstacles.some(({ box, above }) => above && overlapArea(pile, box) > areaOf(pile) * HARD_TOLERANCE)) return null;
  const hard = obstacles.filter((obstacle) => obstacle.hard);
  const onTheWay = hard.flatMap((obstacle) => (obstacle.leftFrom ? [] : [obstacle.box]));
  let best: { pose: CardPose; covered: number } | null = null;
  for (const scale of REST_SCALES) {
    const half = { x: pileHalf.x * scale, y: pileHalf.y * scale };
    const area = 4 * half.x * half.y;
    if (!(area > 0)) return null;
    for (const [dx, dy] of [[0, towardTable], [0, -towardTable], [1, 0], [-1, 0]] as const) {
      for (const shift of REST_SHIFTS) {
        // Only the free axis is kept inside the edges: moving the other would push the card onto its pile.
        const x = dx ? from.x + dx * (pileHalf.x + half.x + PILE_GAP_PX)
          : within(from.x + shift * pileHalf.x * 2, half.x, inner.left, inner.right);
        const y = dy ? from.y + dy * (pileHalf.y + half.y + PILE_GAP_PX)
          : within(from.y + shift * pileHalf.y * 2, half.y, inner.top, inner.bottom);
        const box = { left: x - half.x, right: x + half.x, top: y - half.y, bottom: y + half.y };
        const pose = { ...from, x, y, w: from.w * scale, h: from.h * scale };
        if (!inside(box) || (number && !inside(number.at(pose)))) continue;
        if (hard.some((obstacle) => overlapArea(box, obstacle.box) > area * HARD_TOLERANCE)) continue;
        const covered = obstacles.reduce((sum, obstacle) =>
          (obstacle.hard ? sum : sum + overlapArea(box, obstacle.box) / area), 0);
        // Smaller, or further along, only for a spot that is really freer.
        if (covered >= CLEAR_SHARE && best && covered >= best.covered - CLEAR_SHARE) continue;
        if (!pathIsFree(from, pose, onTheWay, number)) continue;
        if (covered < CLEAR_SHARE) return pose;
        best = { pose, covered };
      }
    }
  }
  return best?.pose ?? null;
}

/** Where a number that does not move stands: beside the count, or under or over
 *  it, on the screen, off what is above the board, and off what else may not be
 *  covered while there is such a place. `null` where there is none. */
export function stillNumberSpot(
  count: PresentingBounds, width: number, height: number, bounds: PresentingBounds, obstacles: readonly SlideObstacle[],
): { x: number; y: number } | null {
  const GAP = 4;
  const clamp = (value: number, low: number, high: number) => Math.min(Math.max(value, low), Math.max(low, high));
  const x = clamp((count.left + count.right) / 2, bounds.left + width / 2, bounds.right - width / 2);
  const y = clamp((count.top + count.bottom) / 2, bounds.top + height / 2, bounds.bottom - height / 2);
  const boxAt = (spot: { x: number; y: number }) => ({
    left: spot.x - width / 2, right: spot.x + width / 2, top: spot.y - height / 2, bottom: spot.y + height / 2,
  });
  const spots = [
    { x: count.right + GAP + width / 2, y }, { x: count.left - GAP - width / 2, y },
    { x, y: count.bottom + GAP + height / 2 }, { x, y: count.top - GAP - height / 2 },
  ].filter((spot) => {
    const box = boxAt(spot);
    return overlapArea(box, bounds) >= areaOf(box) * (1 - HARD_TOLERANCE) && overlapArea(box, count) === 0
      && !obstacles.some((obstacle) => obstacle.above && overlapArea(box, obstacle.box) > 0);
  });
  // The pile itself is under the count anyway; only the rest of the board can rule a spot out.
  const uncovered = spots.find((spot) => !obstacles.some(({ box, hard }) =>
    hard && overlapArea(box, count) === 0 && overlapArea(boxAt(spot), box) > 0));
  return uncovered ?? spots[0] ?? null;
}

const HARD_SURFACES = '[data-testid="stack-panel"], [data-player-hud], [data-hand-card], [data-opponent-hand-card],'
  + ' [data-draw-hand] [data-zone-fan-card], .corner-action-panel';
/** What a permanent draws outside its own box. */
const PERMANENT_MARKS = "[data-attack-arrow], [data-pile-ring], [data-card-affordance-highlight], [data-permanent-count],"
  + " .game-deco-chrome";

/** Every painted arrow as boxes along its line, its head included. */
function arrowBoxes(): PresentingBounds[] {
  const boxes: PresentingBounds[] = [];
  // The arrow layer keeps an arrow it has faded out until its attack is over.
  const isFadedOut = (part: Element) => part.closest("g")?.getAttribute("opacity") === "0";
  // That layer draws a head of its own; the other arrows end in a marker, which has no box.
  for (const head of document.querySelectorAll("[data-arrow-head]")) {
    if (!isFadedOut(head)) boxes.push(head.getBoundingClientRect());
  }
  for (const path of document.querySelectorAll<SVGPathElement>("svg path[marker-end], [data-arrow-line]")) {
    if (isFadedOut(path)) continue;
    // An arrow whose ends are not on screen yet has an empty path, which has no points to ask for.
    const length = path.getAttribute("d") ? path.getTotalLength?.() : 0;
    const matrix = length > 0 ? path.getScreenCTM?.() : null;
    if (!matrix) continue;
    const line = (parseFloat(getComputedStyle(path).strokeWidth) || parseFloat(path.getAttribute("stroke-width") ?? "") || 1)
      * Math.hypot(matrix.a, matrix.b);
    const scale = Math.hypot(matrix.a, matrix.b) || 1;
    const add = (at: number) => {
      const point = path.getPointAtLength(at);
      const x = matrix.a * point.x + matrix.c * point.y + matrix.e;
      const y = matrix.b * point.x + matrix.d * point.y + matrix.f;
      const half = path.hasAttribute("marker-end") && (length - at) * scale <= ARROW_HEAD_LENGTH * line ? ARROW_HEAD_HALF * line : line / 2 + ARROW_EDGE_PX;
      boxes.push({ left: x - half, right: x + half, top: y - half, bottom: y + half });
    };
    for (let at = 0; at < length; at += ARROW_SAMPLE_PX) add(at);
    add(length);
  }
  return boxes;
}

/** Everything on screen around `pile`, a pile's card that stands in `pileBox`.
 *  `inCombat` holds the creatures attacking and blocking. */
export function measureSlideObstacles(
  pile: HTMLElement, inCombat: ReadonlySet<ObjectId>, pileBox: PresentingBounds = pile.getBoundingClientRect(),
): SlideObstacle[] {
  const obstacles: SlideObstacle[] = [];
  const add = (box: PresentingBounds, hard: boolean, kind?: Pick<SlideObstacle, "leftFrom" | "above">) => {
    if (box.right > box.left && box.bottom > box.top) obstacles.push({ box, hard, ...kind });
  };
  add(pileBox, true, { leftFrom: true });
  // The pile's count and combat mark may stand out past its card. Its outline does on every side, so that is left out.
  const group = pile.closest<HTMLElement>("[data-group-visual]") ?? pile;
  for (const count of group.querySelectorAll("[data-permanent-count]")) add(count.getBoundingClientRect(), true, { leftFrom: true });
  for (const mark of group.querySelectorAll("[data-attack-arrow]")) add(mark.getBoundingClientRect(), true);
  for (const surface of document.querySelectorAll<HTMLElement>(HARD_SURFACES)) {
    const box = surface.getBoundingClientRect();
    // An opponent's hand hangs behind the edge of its strip.
    const strip = surface.closest("[data-opponent-hand-clip]");
    add(strip ? clipped(box, strip.getBoundingClientRect()) : box, true, { above: true });
  }
  for (const card of document.querySelectorAll<HTMLElement>("[data-permanent-card]")) {
    if (card === pile || pile.contains(card)) continue;
    const ids = (card.dataset.groupedIds ?? card.dataset.permanentCard ?? "").split(/\s+/).map(Number);
    let box: PresentingBounds = card.getBoundingClientRect();
    if (!(areaOf(box) > 0)) continue;
    for (const mark of (card.closest("[data-group-visual]") ?? card).querySelectorAll(PERMANENT_MARKS)) {
      const marked = mark.getBoundingClientRect();
      if (areaOf(marked) > 0) box = around(box, marked);
    }
    add(box, ids.some((id) => inCombat.has(id)));
  }
  for (const box of arrowBoxes()) add(box, true);
  return obstacles;
}
