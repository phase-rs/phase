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

/** A name, power box or pile count, and the objects whose card carries it. */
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
/** Arrow with both ends on one plate: how far away it starts. */
const STUB_LENGTH = 56;

/** Tried in this order of preference; a side and a depth are kept for the arrow's life. */
const BOWS = [0.07, -0.07, 0.02, 0.13, -0.13, 0.2, -0.2, 0.27, -0.27];
const BOW_SAMPLES = 60;
const SCREEN_MARGIN = 4;

/** Where the name and the power box sit on a card, as shares of its size. */
const NAME = { left: 0.02, top: 0.01, right: 0.72, bottom: 0.125 };
const POWER = { left: 0.8, top: 0.87, right: 1.03, bottom: 1.05 };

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

function part(card: Box, { left, top, right, bottom }: typeof NAME, ids: readonly string[]): Label {
  const x = ((left + right) / 2 - 0.5) * card.width;
  const y = ((top + bottom) / 2 - 0.5) * card.height;
  const cos = Math.cos(card.turn);
  const sin = Math.sin(card.turn);
  return {
    ids,
    x: card.x + x * cos - y * sin,
    y: card.y + x * sin + y * cos,
    width: (right - left) * card.width,
    height: (bottom - top) * card.height,
    turn: card.turn,
  };
}

export function cardLabels(card: Box, ids: readonly string[]): Label[] {
  return [part(card, NAME, ids), part(card, POWER, ids)];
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

/** Just outside a seat's plate, level with its life total. */
export function plateTipPoint(
  plate: LiveRect,
  aimX: number,
  from: Point,
  { slot, count }: Place,
  scale: number,
): Point {
  const gap = PLATE_GAP * scale;
  const right = plate.left + plate.width;
  const bottom = plate.top + plate.height;
  if (from.y >= plate.top && from.y <= bottom && (from.x < plate.left || from.x > right)) {
    return {
      x: from.x < plate.left ? plate.left - gap : right + gap,
      y: plate.top + plate.height / 2 + spread(slot, count, PLATE_TIP_SPACING * scale, plate.height),
    };
  }
  // The row of tips lies along the plate as the life total does, so it always fits: one tip
  // is level with the number, a full row moves aside where the number is near the edge.
  const step = stepOf(count, PLATE_TIP_SPACING * scale, plate.width);
  const half = step * (count - 1) / 2;
  const along = Math.min(1, Math.max(0, (aimX - plate.left) / (plate.width || 1)));
  const middle = plate.left + half + along * (plate.width - 2 * half);
  return {
    x: middle + slot * step,
    y: from.y < plate.top + plate.height / 2 ? plate.top - gap : bottom + gap,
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

/** The shallowest bow that keeps clear of other cards' names, power boxes and counts. */
export function chooseBow(from: Point, tip: Point, labels: readonly Label[], ownIds: readonly string[]): number {
  // The deepest bow leaves the straight line by half its depth.
  const reach = Math.hypot(tip.x - from.x, tip.y - from.y) * 0.14;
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
  for (const depth of BOWS) {
    const bow = depth * side;
    const curve = curveOf(from, tip, bow);
    const crossed = new Set<unknown>();
    for (let i = 1; i < BOW_SAMPLES; i++) {
      const point = pointOn(curve, i / BOW_SAMPLES);
      if (point.x < SCREEN_MARGIN || point.y < SCREEN_MARGIN
        || point.x > window.innerWidth - SCREEN_MARGIN || point.y > window.innerHeight - SCREEN_MARGIN) {
        crossed.add("edge");
      }
      for (const label of others) {
        const dx = point.x - label.x;
        const dy = point.y - label.y;
        if (Math.abs(dx * label.cos + dy * label.sin) <= label.halfWidth
          && Math.abs(dy * label.cos - dx * label.sin) <= label.halfHeight) crossed.add(label);
      }
    }
    const cost = crossed.size + Math.abs(depth) * 6;
    if (cost < best.cost) best = { bow, cost };
  }
  return best.bow;
}
