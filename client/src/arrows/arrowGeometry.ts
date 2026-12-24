import type { LiveRect } from "../hooks/useLiveElementRects.ts";

export interface Point {
  readonly x: number;
  readonly y: number;
}

/** A card, plate or label on screen: its centre, its own size, and how far it is turned. */
export interface Box extends Point {
  readonly width: number;
  readonly height: number;
  /** Radians, clockwise. */
  readonly turn: number;
}

/** A name, power box, loyalty badge or pile count, and the objects whose card carries it. */
export interface Label extends Box {
  readonly ids: readonly string[];
}

/** One arrow as drawn: a quadratic curve from `from` to `tip`. */
export interface Curve {
  readonly from: Point;
  readonly bend: Point;
  readonly tip: Point;
}

/** Between a tip and the edge of the plate it points at, before scaling. */
export const PLATE_GAP = 4;
const PLATE_TIP_SPACING = 16;
const CARD_TIP_SPACING = 22;
const TAIL_SPACING = 12;
/** How much of a card or plate the tips or tails sharing it may take up. */
const SPREAD_SHARE = 0.7;
/** A tip lands this much of the card's size from its centre, toward where it comes from. */
const LANDING_SHARE = 0.12;
/** A strip of a card narrower than this is no place for a tip, in px. */
const SMALLEST_PART = 14;
/** Arrow with both ends on one plate: how far away it starts. */
const STUB_LENGTH = 56;

/** How far an arrow bends, as a share of its length, and in pixels for a long one. */
const BOW = 0.15;
const LONGEST_BOW = 80;
/** The shares of that bend an arrow may take to keep clear of things; below 0 on the other side. */
const BOW_CHOICES = [1, -1, 0.8, -0.8, 0.6, -0.6, 1.2, -1.2, 0.3, -0.3, 0];
const BOW_SAMPLES = 60;
const CROSSING_SAMPLES = 10;
/** What a bow costs, next to crossing one name: leaving the screen, crossing another arrow,
 *  bending to the other side, and each unit of depth more or less than it should have. */
const COST = { edge: 100, arrow: 1.5, side: 0.5, depth: 6 };
const SCREEN_MARGIN = 4;

export function boxOf(rect: LiveRect): Box {
  return {
    x: rect.left + rect.width / 2,
    y: rect.top + rect.height / 2,
    width: rect.outline?.width ?? rect.width,
    height: rect.outline?.height ?? rect.height,
    turn: (rect.outline?.angleDeg ?? 0) * Math.PI / 180,
  };
}

/** `point` as seen by a box lying straight at the origin. */
function within(box: Box, { x, y }: Point): Point {
  const cos = Math.cos(box.turn);
  const sin = Math.sin(box.turn);
  const dx = x - box.x;
  const dy = y - box.y;
  return { x: dx * cos + dy * sin, y: dy * cos - dx * sin };
}

export function contains(box: Box, point: Point): boolean {
  const { x, y } = within(box, point);
  return Math.abs(x) <= box.width / 2 && Math.abs(y) <= box.height / 2;
}

/** How far it is from the middle of `box` to its edge, toward `point`. */
export function reachToward(box: Box, point: Point): number {
  const { x, y } = within(box, point);
  const length = Math.hypot(x, y);
  if (length === 0) return 0;
  return Math.min(
    box.width / 2 / Math.max(Math.abs(x) / length, 1e-6),
    box.height / 2 / Math.max(Math.abs(y) / length, 1e-6),
  );
}

/** The outline of a label as an SVG path. */
export function outlinePath({ x, y, width, height, turn }: Box): string {
  const cos = Math.cos(turn);
  const sin = Math.sin(turn);
  const corner = (u: number, v: number) => {
    const dx = u * width / 2;
    const dy = v * height / 2;
    return `${(x + dx * cos - dy * sin).toFixed(1)} ${(y + dx * sin + dy * cos).toFixed(1)}`;
  };
  return `M${corner(-1, -1)}L${corner(1, -1)}L${corner(1, 1)}L${corner(-1, 1)}Z`;
}

/** How far apart `count` neighbours stand: `spacing`, or closer so all fit in `room`. */
function stepOf(count: number, spacing: number, room: number): number {
  return count > 1 ? Math.min(spacing, room * SPREAD_SHARE / (count - 1)) : spacing;
}

const spread = (slot: number, count: number, spacing: number, room: number) => slot * stepOf(count, spacing, room);

/** The place of an arrow among those sharing an end: 0 in the middle, whole steps apart.
 *  Both numbers pass through fractions while the others close up. */
export interface Place {
  readonly slot: number;
  readonly count: number;
}

/** An arrow starts in the middle of its card. Those leaving one pile stand side by side. */
export function tailPoint(from: Box, { slot, count }: Place, scale: number): Point {
  return { x: from.x + spread(slot, count, TAIL_SPACING * scale, from.width), y: from.y };
}

/** The largest part of `card` that `cover` leaves in view, or all of it where that is too
 *  little to point at. */
export function uncovered(card: Box, cover: LiveRect): Box {
  // The room the card takes up as it lies there, tapped or not.
  const [cos, sin] = [Math.abs(Math.cos(card.turn)), Math.abs(Math.sin(card.turn))];
  const [width, height] = [card.width * cos + card.height * sin, card.width * sin + card.height * cos];
  const [left, top] = [card.x - width / 2, card.y - height / 2];
  const [right, bottom] = [left + width, top + height];
  const [coverRight, coverBottom] = [cover.left + cover.width, cover.top + cover.height];
  if (cover.left >= right || coverRight <= left || cover.top >= bottom || coverBottom <= top) return card;
  const parts = [
    [left, top, Math.min(right, cover.left), bottom],
    [Math.max(left, coverRight), top, right, bottom],
    [left, top, right, Math.min(bottom, cover.top)],
    [left, Math.max(top, coverBottom), right, bottom],
  ].map(([x0, y0, x1, y1]) => ({ x: (x0 + x1) / 2, y: (y0 + y1) / 2, width: Math.max(0, x1 - x0), height: Math.max(0, y1 - y0), turn: 0 }))
    .filter(({ width, height }) => Math.min(width, height) >= SMALLEST_PART);
  return parts.reduce((best, next) => (next.width * next.height > best.width * best.height ? next : best), parts[0] ?? card);
}

export function covers({ left, top, width, height }: LiveRect, { x, y }: Point): boolean {
  return x >= left && x <= left + width && y >= top && y <= top + height;
}

/** Which side of `to` the arrows from these sources land on, -1 to 1: one answer for all of
 *  them, so their tips form one row. It passes through 0 where they come from both sides. */
export function leanToward(to: Box, sources: readonly Point[], sideways: boolean): number {
  const leans = sources.map((from) => {
    const [distance, extent] = sideways ? [from.x - to.x, to.width] : [from.y - to.y, to.height];
    // A card scrolled out of its row keeps an edge without height.
    return distance === 0 ? 0 : distance / extent;
  });
  return leans.reduce((sum, lean) => sum + Math.max(-1, Math.min(1, lean)), 0) / leans.length;
}

/** Inside the card it points at, on the side the arrows on it come from. */
export function cardTipPoint(to: Box, { slot, count }: Place, sideways: boolean, lean: number, scale: number): Point {
  const across = spread(slot, count, CARD_TIP_SPACING * scale, sideways ? to.height : to.width);
  return sideways
    ? { x: to.x + lean * to.width * LANDING_SHARE, y: to.y + across }
    : { x: to.x + across, y: to.y + lean * to.height * LANDING_SHARE };
}

/** The edge of a plate that an arrow from here ends at. */
export function plateEdge(plate: LiveRect, from: Point): "left" | "right" | "top" | "bottom" {
  const right = plate.left + plate.width;
  if (from.y >= plate.top && from.y <= plate.top + plate.height && (from.x < plate.left || from.x > right)) {
    return from.x < plate.left ? "left" : "right";
  }
  return from.y < plate.top + plate.height / 2 ? "top" : "bottom";
}

/** The corners a tip passes on its way round the outside of a plate from one place beside
 *  it to another. None when one of them is on the plate itself. */
export function cornersBetween(plate: LiveRect, from: Point, to: Point, scale: number): Point[] {
  const gap = PLATE_GAP * scale;
  const [left, right] = [plate.left - gap, plate.left + plate.width + gap];
  const [top, bottom] = [plate.top - gap, plate.top + plate.height + gap];
  // Clockwise; corner `n` lies between edge `n` and the next one.
  const corners = [{ x: right, y: top }, { x: right, y: bottom }, { x: left, y: bottom }, { x: left, y: top }];
  const edgeAt = ({ x, y }: Point) => [
    y <= plate.top, x >= plate.left + plate.width, y >= plate.top + plate.height, x <= plate.left,
  ].indexOf(true);
  const [start, end] = [edgeAt(from), edgeAt(to)];
  if (start < 0 || end < 0) return [];
  const clockwise = Array.from({ length: (end - start + 4) % 4 }, (_, step) => corners[(start + step) % 4]);
  const other = Array.from({ length: (start - end + 4) % 4 }, (_, step) => corners[(start - 1 - step + 4) % 4]);
  return lengthOf([from, ...clockwise, to]) <= lengthOf([from, ...other, to]) ? clockwise : other;
}

function lengthOf(path: readonly Point[]): number {
  return path.slice(1).reduce((sum, { x, y }, i) => sum + Math.hypot(x - path[i].x, y - path[i].y), 0);
}

/** The point after this `share` of the way along straight pieces. */
export function pointAlong(path: readonly Point[], share: number): Point {
  let left = lengthOf(path) * share;
  for (let i = 1; i < path.length; i++) {
    const [a, b] = [path[i - 1], path[i]];
    const length = Math.hypot(b.x - a.x, b.y - a.y);
    if (left <= length && length > 0) return { x: a.x + (b.x - a.x) * left / length, y: a.y + (b.y - a.y) * left / length };
    left -= length;
  }
  return path[path.length - 1];
}

/** Where one of a row of tips lies along a plate's edge. The row lies along it as the life
 *  total does, so it always fits: one tip is level with the number, a full row moves aside
 *  where the number is near the end. */
function alongEdge(start: number, length: number, aim: number, { slot, count }: Place, scale: number): number {
  const step = stepOf(count, PLATE_TIP_SPACING * scale, length);
  const half = step * (count - 1) / 2;
  const share = Math.min(1, Math.max(0, (aim - start) / (length || 1)));
  return start + half + share * (length - 2 * half) + slot * step;
}

/** Just outside a seat's plate, level with its life total. */
export function plateTipPoint(
  plate: LiveRect,
  aim: Point,
  from: Point,
  { slot, count }: Place,
  scale: number,
): Point {
  const gap = PLATE_GAP * scale;
  const edge = plateEdge(plate, from);
  if (edge === "left" || edge === "right") {
    return {
      x: edge === "left" ? plate.left - gap : plate.left + plate.width + gap,
      y: alongEdge(plate.top, plate.height, aim.y, { slot, count }, scale),
    };
  }
  return {
    x: alongEdge(plate.left, plate.width, aim.x, { slot, count }, scale),
    y: edge === "top" ? plate.top - gap : plate.top + plate.height + gap,
  };
}

/** Where an arrow starts whose card and target are both off screen, on one plate. */
export function stubPoint(plate: LiveRect): Point {
  const x = plate.left + plate.width / 2;
  const above = plate.top + plate.height / 2 >= window.innerHeight / 2;
  return { x, y: above ? plate.top - STUB_LENGTH : plate.top + plate.height + STUB_LENGTH };
}

export function curveOf(from: Point, tip: Point, bow: number): Curve {
  return {
    from,
    tip,
    bend: {
      x: (from.x + tip.x) / 2 + (tip.y - from.y) * bow,
      y: (from.y + tip.y) / 2 - (tip.x - from.x) * bow,
    },
  };
}

export function pointOn({ from, bend, tip }: Curve, share: number): Point {
  const rest = 1 - share;
  return {
    x: rest * rest * from.x + 2 * rest * share * bend.x + share * share * tip.x,
    y: rest * rest * from.y + 2 * rest * share * bend.y + share * share * tip.y,
  };
}

/** The first `share` of a curve, itself a curve. */
export function drawnPart(curve: Curve, share: number): Curve {
  const { from, bend } = curve;
  return {
    from,
    bend: { x: from.x + (bend.x - from.x) * share, y: from.y + (bend.y - from.y) * share },
    tip: pointOn(curve, share),
  };
}

/** The bend a new arrow should have, before it makes way for anything. */
export function fullBow(length: number): number {
  return Math.min(BOW, LONGEST_BOW / Math.max(1, length));
}

/** The middle part of a curve: arrows from one card or to one target may meet at its ends. */
function middleOf(curve: Curve): Point[] {
  return Array.from({ length: CROSSING_SAMPLES + 1 }, (_, i) => pointOn(curve, 0.1 + 0.8 * i / CROSSING_SAMPLES));
}

function cross(one: readonly Point[], other: readonly Point[]): boolean {
  const side = (a: Point, b: Point, c: Point) => Math.sign((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x));
  for (let i = 1; i < one.length; i++) {
    const a = one[i - 1];
    const b = one[i];
    for (let j = 1; j < other.length; j++) {
      const c = other[j - 1];
      const d = other[j];
      if (Math.max(a.x, b.x) < Math.min(c.x, d.x) || Math.max(c.x, d.x) < Math.min(a.x, b.x)
        || Math.max(a.y, b.y) < Math.min(c.y, d.y) || Math.max(c.y, d.y) < Math.min(a.y, b.y)) continue;
      if (side(a, b, c) * side(a, b, d) <= 0 && side(c, d, a) * side(c, d, b) <= 0) return true;
    }
  }
  return false;
}

/** How a new arrow bends: as far as it should, or a bit more, less or to the other side if
 *  that keeps it clear of `drawn` arrows and other cards' names, power boxes and counts. */
export function chooseBow(
  from: Point,
  tip: Point,
  labels: readonly Label[],
  ownIds: readonly string[],
  drawn: readonly Curve[],
): number {
  const length = Math.hypot(tip.x - from.x, tip.y - from.y);
  const full = fullBow(length);
  // The deepest bow leaves the straight line by half its depth.
  const reach = length * full * 0.6;
  const drawnMiddles = drawn.map(middleOf);
  const others = labels
    .filter(({ ids, x, y, width, height }) => {
      const near = reach + (width + height) / 2;
      return x > Math.min(from.x, tip.x) - near && x < Math.max(from.x, tip.x) + near
        && y > Math.min(from.y, tip.y) - near && y < Math.max(from.y, tip.y) + near
        && !ids.some((id) => ownIds.includes(id));
    })
    .map(({ x, y, width, height, turn }) => ({
      x, y, halfWidth: width / 2, halfHeight: height / 2, cos: Math.cos(turn), sin: Math.sin(turn),
    }));
  const side = tip.x >= from.x ? 1 : -1;
  let best = { bow: 0, cost: Infinity };
  for (const choice of BOW_CHOICES) {
    const bow = choice * full * side;
    const curve = curveOf(from, tip, bow);
    const crossed = new Set<unknown>();
    let leaves = false;
    for (let i = 1; i < BOW_SAMPLES; i++) {
      const point = pointOn(curve, i / BOW_SAMPLES);
      if (point.x < SCREEN_MARGIN || point.y < SCREEN_MARGIN
        || point.x > window.innerWidth - SCREEN_MARGIN || point.y > window.innerHeight - SCREEN_MARGIN) {
        leaves = true;
      }
      for (const label of others) {
        const dx = point.x - label.x;
        const dy = point.y - label.y;
        if (Math.abs(dx * label.cos + dy * label.sin) <= label.halfWidth
          && Math.abs(dy * label.cos - dx * label.sin) <= label.halfHeight) crossed.add(label);
      }
    }
    const middle = middleOf(curve);
    const cost = crossed.size
      + (leaves ? COST.edge : 0)
      + drawnMiddles.filter((other) => cross(middle, other)).length * COST.arrow
      + (choice < 0 ? COST.side : 0)
      + Math.abs(Math.abs(choice) - 1) * full * COST.depth;
    if (cost < best.cost) best = { bow, cost };
  }
  return best.bow;
}
