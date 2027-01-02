import { polygonOf, type Polygon } from "../animation/tileShape.ts";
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
/** Candidate shares of the full bend, in shared-source tie order. Negative shares
 *  bend to the other side. Independent arrows prefer smaller bends on a tie. */
const FANNED_BOW_CHOICES = [1, -1, 0.8, -0.8, 0.6, -0.6, 1.2, -1.2, 0.3, -0.3, 0];
const INDEPENDENT_BOW_CHOICES = [...FANNED_BOW_CHOICES].sort((a, b) => Math.abs(a) - Math.abs(b));
const BOW_SAMPLES = 60;
const CROSSING_SAMPLES = 10;
/** What a bow costs, next to crossing one name: leaving the screen and crossing another arrow;
 *  for arrows fanned out from one source, the side and depth of the bend too. */
const COST = { edge: 100, arrow: 1.5, side: 0.5, depth: 6 };
const SCREEN_MARGIN = 4;
/** The radius of the stack panel's round corners, StackDisplay's `rounded-[10px]`. */
const PANEL_CORNER = 10;
/** An arrow that reaches this far into a name, or less, doesn't cross it: less than a player
 *  sees, and a hair's touch would otherwise send the arrow right through another name instead. */
const GRAZE = 0.5;
/** What rounding may move a point by: an arrow lying along a box's side still meets the box. */
const ROUNDING = 1e-9;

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
export function outlinePath(box: Box): string {
  const [first, ...rest] = cornersOf(box).map(({ x, y }) => `${x.toFixed(1)} ${y.toFixed(1)}`);
  return `M${first}${rest.map((corner) => `L${corner}`).join("")}Z`;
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

/** The corners of a box as it lies, clockwise from its own top left. */
function cornersOf({ x, y, width, height, turn }: Box): Point[] {
  const cos = Math.cos(turn);
  const sin = Math.sin(turn);
  return [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(([u, v]) => {
    const dx = u * width / 2;
    const dy = v * height / 2;
    return { x: x + dx * cos - dy * sin, y: y + dx * sin + dy * cos };
  });
}

/** The part of a convex `shape` on one side of a straight line along the screen. */
function cut(shape: readonly Point[], axis: "x" | "y", limit: number, keep: "below" | "above"): Point[] {
  return clip(shape, (point) => (keep === "below" ? limit - point[axis] : point[axis] - limit));
}

/** The part of a convex `shape` on the side of a straight line where `beyond` isn't below 0. */
function clip(shape: readonly Point[], beyond: (point: Point) => number): Point[] {
  return shape.flatMap((from, i) => {
    const to = shape[(i + 1) % shape.length];
    const [here, there] = [beyond(from), beyond(to)];
    const kept = here >= 0 ? [from] : [];
    // A corner right on the line is kept as it is, not a second time as a crossing.
    if (here * there >= 0) return kept;
    const share = here / (here - there);
    return [...kept, { x: from.x + (to.x - from.x) * share, y: from.y + (to.y - from.y) * share }];
  });
}

/** An upright box inside a convex `shape`, around its middle of mass and in the proportions of
 *  its bounds, so that a tip placed in it lands on the shape; the shape itself where it is an
 *  upright rectangle. Null where the shape's bounds are too narrow to point at. */
function roomIn(shape: readonly Point[], smallest = SMALLEST_PART): { box: Box; area: number } | null {
  const xs = shape.map(({ x }) => x);
  const ys = shape.map(({ y }) => y);
  const [width, height] = [Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys)];
  if (!(Math.min(width, height) >= smallest)) return null;
  const [midX, midY] = [Math.min(...xs) + width / 2, Math.min(...ys) + height / 2];
  let [twice, sumX, sumY] = [0, 0, 0];
  shape.forEach((from, i) => {
    const to = shape[(i + 1) % shape.length];
    const cross = (from.x - midX) * (to.y - midY) - (to.x - midX) * (from.y - midY);
    twice += cross;
    sumX += (from.x + to.x - 2 * midX) * cross;
    sumY += (from.y + to.y - 2 * midY) * cross;
  });
  if (twice === 0) return null;
  const centre = { x: midX + sumX / (3 * twice), y: midY + sumY / (3 * twice) };
  // The largest share of those bounds that, put on the middle of mass, stays behind every edge.
  const share = shape.reduce((least, from, i) => {
    const to = shape[(i + 1) % shape.length];
    const normal = { x: to.y - from.y, y: from.x - to.x };
    const reach = Math.abs(normal.x) * width / 2 + Math.abs(normal.y) * height / 2;
    const room = Math.abs(normal.x * (from.x - centre.x) + normal.y * (from.y - centre.y));
    return reach > 0 ? Math.min(least, room / reach) : least;
  }, 1);
  const whole = share > 1 - 1e-9 ? 1 : share;
  return { box: { ...centre, width: width * whole, height: height * whole, turn: 0 }, area: Math.abs(twice) / 2 };
}

/** Room in the largest part of `card`, as painted, that shows: inside `view` where a row's
 *  edge cuts the card, and beside `cover`. Where `cover` leaves too little to point at, all
 *  that the view shows of it. */
export function uncovered(card: Box, cover: LiveRect | null, view?: LiveRect): Box {
  const room = roomOf(card, cover, view);
  if (!view) return room;
  // A card scrolled almost out of its row keeps an edge of it, which its arrows end on. They
  // get there over the last pixels, not in one step when the last corner of the card is gone.
  const share = Math.min(1, view.height / SMALLEST_PART);
  if (share === 1) return room;
  const edge = boxOf(view);
  const between = (from: number, to: number) => from + (to - from) * share;
  return {
    x: between(edge.x, room.x), y: between(edge.y, room.y),
    width: between(edge.width, room.width), height: between(edge.height, room.height), turn: 0,
  };
}

function roomOf(card: Box, cover: LiveRect | null, view?: LiveRect): Box {
  let shape = cornersOf(card);
  if (view) {
    shape = cut(shape, "x", view.left, "above");
    shape = cut(shape, "x", view.left + view.width, "below");
    shape = cut(shape, "y", view.top, "above");
    shape = cut(shape, "y", view.top + view.height, "below");
  }
  // Only a corner of the card's bounds is in view, with none of the card in it.
  if (shape.length === 0) return view ? boxOf(view) : card;
  const whole = () => (view ? roomIn(shape, 0)?.box ?? boxOf(view) : card);
  if (!cover) return whole();
  const xs = shape.map(({ x }) => x);
  const ys = shape.map(({ y }) => y);
  const [coverRight, coverBottom] = [cover.left + cover.width, cover.top + cover.height];
  if (cover.left >= Math.max(...xs) || coverRight <= Math.min(...xs)
    || cover.top >= Math.max(...ys) || coverBottom <= Math.min(...ys)) return whole();
  const parts = [
    cut(shape, "x", cover.left, "below"),
    cut(shape, "x", coverRight, "above"),
    cut(shape, "y", cover.top, "below"),
    cut(shape, "y", coverBottom, "above"),
  ].flatMap((part) => roomIn(part) ?? []);
  return parts.reduce((best, next) => (next.area > best.area ? next : best), parts[0])?.box ?? whole();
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

/** One coordinate of a curve's point at `share`, from its three points' coordinates. */
export function quadratic(from: number, bend: number, tip: number, share: number): number {
  const rest = 1 - share;
  return rest * rest * from + 2 * rest * share * bend + share * share * tip;
}

/** One coordinate of the middle point of a curve's first `share`, which ends at
 *  `quadratic` of the same share. */
export function partBend(from: number, bend: number, share: number): number {
  return from + (bend - from) * share;
}

export function pointOn({ from, bend, tip }: Curve, share: number): Point {
  return { x: quadratic(from.x, bend.x, tip.x, share), y: quadratic(from.y, bend.y, tip.y, share) };
}

/** The first `share` of a curve, itself a curve. */
export function drawnPart(curve: Curve, share: number): Curve {
  const { from, bend } = curve;
  return {
    from,
    bend: { x: partBend(from.x, bend.x, share), y: partBend(from.y, bend.y, share) },
    tip: pointOn(curve, share),
  };
}

/** The full bend an arrow's choices are shares of, before it makes way for anything. */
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

/** Whether a quadratic curve meets the edge from `p` to `q`. */
function reachesEdge(p: Point, q: Point, { from, bend, tip }: Curve): boolean {
  const [dx, dy] = [q.x - p.x, q.y - p.y];
  // Each of the curve's points, across the edge's line and along it from `p`.
  const across = (r: Point) => dx * (r.y - p.y) - dy * (r.x - p.x);
  const along = (r: Point) => dx * (r.x - p.x) + dy * (r.y - p.y);
  const [a0, a1, a2] = [across(from), across(bend), across(tip)];
  // A curve stays between its three points: all on one side, it never reaches the line.
  if ((a0 > 0 && a1 > 0 && a2 > 0) || (a0 < 0 && a1 < 0 && a2 < 0)) return false;
  const square = a0 - 2 * a1 + a2;
  const linear = 2 * (a1 - a0);
  const discriminant = linear * linear - 4 * square * a0;
  if (discriminant < 0) return false;
  // The form of the roots that stays exact when `square` is nearly zero; a root that does
  // not exist comes out infinite or NaN, and neither is within 0 to 1.
  const root = -(linear + (linear < 0 ? -1 : 1) * Math.sqrt(discriminant)) / 2;
  const length = Math.hypot(dx, dy);
  return [root / square, a0 / root].some((t) => {
    if (!(t >= 0 && t <= 1)) return false;
    const at = (1 - t) * (1 - t) * along(from) + 2 * (1 - t) * t * along(bend) + t * t * along(tip);
    return at >= -ROUNDING * length && at <= (length + ROUNDING) * length;
  });
}

/** Whether a curve meets a convex `shape`, its corners clockwise: it starts inside or on an
 *  edge, or reaches one of the edges. */
function meets(shape: readonly Point[], curve: Curve): boolean {
  const next = (i: number) => shape[(i + 1) % shape.length];
  const inside = shape.every((p, i) =>
    (next(i).x - p.x) * (curve.from.y - p.y) - (next(i).y - p.y) * (curve.from.x - p.x) >= 0);
  return inside || shape.some((p, i) => reachesEdge(p, next(i), curve));
}

/** The outline of each covering panel, made for the first label that needs it and reused by
 *  every label and arrow of the same measurement of the panel. */
const outlines = new WeakMap<LiveRect, Polygon>();

function outlineOf(cover: LiveRect): Polygon {
  let outline = outlines.get(cover);
  if (!outline) {
    const { left, top, width, height } = cover;
    outline = polygonOf({ x: left + width / 2, y: top + height / 2, w: width, h: height, angleDeg: 0, radius: PANEL_CORNER - 1 });
    outlines.set(cover, outline);
  }
  return outline;
}

/** The parts of a label the player sees, less a graze at its edges: all of it, or what
 *  reaches past each side of the stack panel's outline. */
function shownParts(label: Box, cover: LiveRect | null): Point[][] {
  // A hair more than the graze at each edge, or a curve exactly that far in would count.
  const inset = 2 * (GRAZE + 2 * ROUNDING);
  if (Math.min(label.width, label.height) <= inset) return [];
  const shape = cornersOf({ ...label, width: label.width - inset, height: label.height - inset });
  const [xs, ys] = [shape.map(({ x }) => x), shape.map(({ y }) => y)];
  if (!cover || Math.max(...xs) <= cover.left || Math.min(...xs) >= cover.left + cover.width
    || Math.max(...ys) <= cover.top || Math.min(...ys) >= cover.top + cover.height) return [shape];
  // A rounded box is its inner box grown by the corner radius, and convex: a name is wholly
  // under the panel when each of its corners is, and then there is nothing to cut.
  const radius = Math.min(PANEL_CORNER, cover.width / 2, cover.height / 2);
  const beside = (at: number, start: number, length: number) =>
    at - Math.min(Math.max(at, start + radius), start + length - radius);
  if (shape.every(({ x, y }) =>
    beside(x, cover.left, cover.width) ** 2 + beside(y, cover.top, cover.height) ** 2 <= radius ** 2)) return [];
  // With round corners a pixel tighter than the panel's, the outline holds the whole panel, so
  // nothing under it counts, though touching exactly on its edge does. A sliver under GRAZE
  // showing at a corner may count as covered.
  const outline = outlineOf(cover);
  return outline.flatMap(([x, y], i) => {
    const [nextX, nextY] = outline[(i + 1) % outline.length];
    const beyond = (point: Point) => (nextY - y) * (point.x - x) - (nextX - x) * (point.y - y);
    const part = clip(shape, beyond);
    // A part that lies all along this side has nothing showing.
    return part.some((point) => beyond(point) > 0) ? [part] : [];
  });
}

/** How a new arrow bends: the choice with the least cost for the names, the
 *  screen edge and `drawn` arrows it meets, straight unless something is in the way. On a tie
 *  the earlier choice stays, so an arrow that can go straight does. */
export function chooseBow(
  from: Point,
  tip: Point,
  labels: readonly Label[],
  ownIds: readonly string[],
  drawn: readonly Curve[],
  cover: LiveRect | null = null,
  fanned = false,
): number {
  const length = Math.hypot(tip.x - from.x, tip.y - from.y);
  const full = fullBow(length);
  // The deepest bow, 1.2 of the full one, leaves the straight line by half its depth.
  const reach = length * full * 0.6;
  const drawnMiddles = drawn.map(middleOf);
  const others = labels.filter(({ ids, x, y, width, height }) => {
    const near = reach + (width + height) / 2;
    return x > Math.min(from.x, tip.x) - near && x < Math.max(from.x, tip.x) + near
      && y > Math.min(from.y, tip.y) - near && y < Math.max(from.y, tip.y) + near
      && !ids.some((id) => ownIds.includes(id));
  }).map((label) => ({ x: label.x, y: label.y, reach: Math.hypot(label.width, label.height) / 2 + 1, parts: shownParts(label, cover) }));
  const side = tip.x >= from.x ? 1 : -1;
  let best = { bow: 0, cost: Infinity };
  for (const choice of fanned ? FANNED_BOW_CHOICES : INDEPENDENT_BOW_CHOICES) {
    const bow = choice * full * side;
    const curve = curveOf(from, tip, bow);
    let leaves = false;
    for (let i = 1; i < BOW_SAMPLES; i++) {
      const point = pointOn(curve, i / BOW_SAMPLES);
      if (point.x < SCREEN_MARGIN || point.y < SCREEN_MARGIN
        || point.x > window.innerWidth - SCREEN_MARGIN || point.y > window.innerHeight - SCREEN_MARGIN) {
        leaves = true;
      }
    }
    // A curve stays within the bounds of its three points, so a name well outside them is clear.
    const [xs, ys] = [[from.x, curve.bend.x, tip.x], [from.y, curve.bend.y, tip.y]];
    const [left, right, top, bottom] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
    const crossed = others.filter(({ x, y, reach, parts }) => x + reach >= left && x - reach <= right
      && y + reach >= top && y - reach <= bottom && parts.some((part) => meets(part, curve))).length;
    const middle = middleOf(curve);
    const cost = crossed
      + (leaves ? COST.edge : 0)
      + drawnMiddles.filter((other) => cross(middle, other)).length * COST.arrow
      // Arrows from one source run side by side when straight: they fan out as full bends.
      + (fanned ? (choice < 0 ? COST.side : 0) + Math.abs(Math.abs(choice) - 1) * full * COST.depth : 0);
    if (cost < best.cost) best = { bow, cost };
  }
  return best.bow;
}
