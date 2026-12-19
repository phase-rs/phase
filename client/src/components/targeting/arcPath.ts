import { ARROW_ENDPOINT_GAP } from "./arrowVisuals.ts";

export interface Point {
  x: number;
  y: number;
}

/** A tilted element's own box about the same centre as its measured bounds. */
export interface RotatedOutline {
  width: number;
  height: number;
  /** Clockwise rotation about the box centre, in degrees. */
  angleDeg: number;
}

export interface RectLike {
  left: number;
  top: number;
  width: number;
  height: number;
  /** Present when the element is tilted: `width`/`height` above are the
   *  transformed box's bounds, so the edge test runs against this outline. */
  outline?: RotatedOutline;
}

function controlPoint(from: Point, to: Point, dist: number, offset: number, side: 1 | -1): Point {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const nx = (-dy / dist) * side;
  const ny = (dx / dist) * side;
  return {
    x: (from.x + to.x) / 2 + nx * offset,
    y: (from.y + to.y) / 2 + ny * offset,
  };
}

function pathFromControl(from: Point, to: Point, control: Point): string {
  return `M ${from.x} ${from.y} Q ${control.x} ${control.y} ${to.x} ${to.y}`;
}

export function getArcPath(from: Point, to: Point): string {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const dist = Math.sqrt(dx * dx + dy * dy);
  // Coincident endpoints (a self-target, or two anchors overlapping mid-layout):
  // the perpendicular unit vector `-dy/dist` is 0/0 = NaN, which propagates into
  // the control point (NaN * 0 is still NaN) and yields an invalid `d` attribute.
  // There is no arc to draw, so emit a degenerate line instead.
  if (dist === 0) {
    return `M ${from.x} ${from.y} L ${to.x} ${to.y}`;
  }
  // Perpendicular offset for curve — proportional to distance
  const control = controlPoint(from, to, dist, Math.min(80, dist * 0.3), 1);
  return pathFromControl(from, to, control);
}

/** How far a centred box of `width`×`height` travels along the unit direction
 *  `(ux, uy)` before it hits an edge. */
function boxEdgeDistance(width: number, height: number, ux: number, uy: number): number {
  const halfWidth = width / 2;
  const halfHeight = height / 2;
  const tx = ux === 0 ? Number.POSITIVE_INFINITY : halfWidth / Math.abs(ux);
  const ty = uy === 0 ? Number.POSITIVE_INFINITY : halfHeight / Math.abs(uy);
  const distance = Math.min(tx, ty);
  return Number.isFinite(distance) ? distance : 0;
}

/** How far `center` travels along the unit direction `(ux, uy)` before it hits
 *  the rect's edge. A tilted element is tested against its own turned outline:
 *  rotating the ray into the card's frame keeps the distance unchanged, so a
 *  quarter-turned card answers with its visible width and height (not the
 *  portrait box), and an arbitrary tilt meets the actual edge. */
function edgeDistance(rect: RectLike, ux: number, uy: number): number {
  const outline = rect.outline;
  if (!outline) return boxEdgeDistance(rect.width, rect.height, ux, uy);
  const radians = (outline.angleDeg * Math.PI) / 180;
  const cos = Math.cos(radians);
  const sin = Math.sin(radians);
  return boxEdgeDistance(
    outline.width,
    outline.height,
    cos * ux + sin * uy,
    -sin * ux + cos * uy,
  );
}

function centerOf(rect: RectLike): Point {
  return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
}

/** Where the segment from `origin` to `target` first enters `rect`, as a share
 *  of the segment (0 at origin, 1 at target), or null when it does not cross
 *  the rect. Seat plates are axis-aligned; a tilted card uses
 *  {@link edgeDistance}. */
function segmentRectEntry(origin: Point, target: Point, rect: RectLike): number | null {
  const axes: readonly [number, number, number, number][] = [
    [origin.x, target.x - origin.x, rect.left, rect.left + rect.width],
    [origin.y, target.y - origin.y, rect.top, rect.top + rect.height],
  ];
  let enter = 0;
  let exit = 1;
  for (const [start, delta, min, max] of axes) {
    if (Math.abs(delta) < 1e-9) {
      if (start < min || start > max) return null;
      continue;
    }
    const first = (min - start) / delta;
    const second = (max - start) / delta;
    enter = Math.max(enter, Math.min(first, second));
    exit = Math.min(exit, Math.max(first, second));
    if (enter > exit) return null;
  }
  return enter;
}

function trimAlongLine(
  to: RectLike,
  fromCenter: Point,
  ux: number,
  uy: number,
  distance: number,
  startDistance: number,
  endDistance: number,
  startGap: number,
  endGap: number,
  closeReach?: number,
): { from: Point; to: Point } {
  const toCenter = centerOf(to);
  // Overlapping boxes (a card on top of its own stack row) leave no segment
  // between their facing edges; keep the centres rather than emit a path whose
  // ends have swapped.
  const span = distance - startDistance - endDistance;
  if (span <= 2) {
    return { from: fromCenter, to: toCenter };
  }
  // Adjacent boxes can leave less room than both gaps; shrink them together so
  // the endpoints never cross (which would flip the path and the head).
  const room = Math.max(0, span - 2);
  const totalGap = startGap + endGap;
  const shrink = totalGap > room && totalGap > 0 ? room / totalGap : 1;
  // Distances along the centre line from the source centre. The target end
  // pulls back by the head tip's projection too, so the visible tip keeps the
  // gap even though the marker projects past the path end.
  let start = startDistance + startGap * shrink;
  let end = distance - endDistance - endGap * shrink;
  // Nearly touching boxes (a blocker right under its attacker) leave only a
  // stub between the edges. Reach well into both instead, in proportion to
  // their size, so the arrow reads on every screen. The target still pulls
  // back by the tip projection, so the visible tip stays at the reach point.
  if (closeReach !== undefined && end - start < (startDistance + endDistance) / 2) {
    const tipProjection = Math.max(0, endGap - startGap);
    start = startDistance * closeReach;
    end = distance - endDistance * closeReach - tipProjection;
  }
  return {
    from: { x: fromCenter.x + ux * start, y: fromCenter.y + uy * start },
    to: { x: fromCenter.x + ux * end, y: fromCenter.y + uy * end },
  };
}

/** How far from each anchor's centre, as a share of the way to its edge, an
 *  arrow between two nearly touching anchors starts and ends. */
/** A combat arrow as a straight line from `from` to the visible tip `to`, as on
 *  main and in the approved mock-up. The path ends `tipProjection` short of the
 *  tip so the arrowhead's point lands on `to`. Written as a quadratic with its
 *  control point at the middle so it reads like every other arrow path. */
export function straightArrowPath(from: Point, to: Point, tipProjection = 0): string {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const length = Math.hypot(dx, dy);
  const pull = length > 0 ? Math.min(tipProjection, length / 2) / length : 0;
  const end = { x: to.x - dx * pull, y: to.y - dy * pull };
  const control = { x: (from.x + end.x) / 2, y: (from.y + end.y) / 2 };
  return `M ${from.x} ${from.y} Q ${control.x} ${control.y} ${end.x} ${end.y}`;
}

export const CLOSE_ANCHOR_REACH = 0.25;

/**
 * The two points an arrow between two boxed anchors should actually connect:
 * where the centre-to-centre line leaves the source box and where it reaches
 * the target box, each pulled back by `gap` (default `ARROW_ENDPOINT_GAP`,
 * scaled by the caller), with the target end pulled back further by
 * `tipProjection` so the marker's visible tip keeps the gap.
 *
 * The mock-up draws arcs edge to edge — its head sits on the target's near
 * edge, never under it. Connecting centres instead buries the notched head
 * behind the card or HUD plate, which is why an attack on the local player
 * appeared to stop at the slim bar with no head: the bar (z-40) paints over the
 * combat layer (z-30).
 */
export function trimArrowEndpoints(
  from: RectLike,
  to: RectLike,
  gap: number = ARROW_ENDPOINT_GAP,
  /** Set for card-to-card arrows, which draw over both ends. Leave unset where
   *  an end is a plate that paints above the arrow layer. */
  closeReach?: number,
  /** Extra pullback at the target end for the head marker's projection past
   *  the path end (`ARROW_HEAD_TIP_PROJECTION * strokeWidth`), so the visible
   *  tip — not the path end — stops `gap` from the target edge. */
  tipProjection: number = 0,
): { from: Point; to: Point } {
  const fromCenter = centerOf(from);
  const toCenter = centerOf(to);
  const dx = toCenter.x - fromCenter.x;
  const dy = toCenter.y - fromCenter.y;
  const distance = Math.sqrt(dx * dx + dy * dy);
  if (!Number.isFinite(distance) || distance <= 1) {
    return { from: fromCenter, to: toCenter };
  }
  const ux = dx / distance;
  const uy = dy / distance;
  const startDistance = edgeDistance(from, ux, uy);
  const endDistance = edgeDistance(to, -ux, -uy);
  return trimAlongLine(
    to, fromCenter, ux, uy, distance, startDistance, endDistance,
    gap, gap + tipProjection, closeReach,
  );
}

/**
 * An arrow whose target is a body box but whose aim is an interior point, such
 * as a life total inside its HUD plate. The source still stops at its edge; the
 * target stops where the source-centre-to-aim line enters the body's edge,
 * one gap plus `tipProjection` short (so the visible tip is one gap short).
 * Falls back to the body's own centre when the line misses it.
 */
export function trimArrowToAim(
  from: RectLike,
  to: RectLike,
  aim: Point,
  gap: number = ARROW_ENDPOINT_GAP,
  /** Head marker projection past the path end, pulled back so the visible tip
   *  keeps `gap` from the target edge. */
  tipProjection: number = 0,
): { from: Point; to: Point } {
  const fromCenter = centerOf(from);
  const dx = aim.x - fromCenter.x;
  const dy = aim.y - fromCenter.y;
  const distance = Math.sqrt(dx * dx + dy * dy);
  if (!Number.isFinite(distance) || distance <= 1) {
    return { from: fromCenter, to: centerOf(to) };
  }
  const entry = segmentRectEntry(fromCenter, aim, to);
  if (entry === null) {
    return trimArrowEndpoints(from, to, gap, undefined, tipProjection);
  }
  const ux = dx / distance;
  const uy = dy / distance;
  const startDistance = edgeDistance(from, ux, uy);
  const endDistance = distance * (1 - entry);
  return trimAlongLine(
    to, fromCenter, ux, uy, distance, startDistance, endDistance,
    gap, gap + tipProjection,
  );
}

/**
 * An arrow whose target end is already placed at a point (for example the top
 * edge of the viewer's bar, one gap clear of the surface). Only the source end
 * is trimmed, one gap past its edge toward the point.
 */
export function trimArrowToPoint(
  from: RectLike,
  point: Point,
  gap: number = ARROW_ENDPOINT_GAP,
): { from: Point; to: Point } {
  const fromCenter = centerOf(from);
  const dx = point.x - fromCenter.x;
  const dy = point.y - fromCenter.y;
  const distance = Math.sqrt(dx * dx + dy * dy);
  if (!Number.isFinite(distance) || distance <= 1) {
    return { from: fromCenter, to: point };
  }
  const ux = dx / distance;
  const uy = dy / distance;
  const startDistance = edgeDistance(from, ux, uy);
  const start = Math.min(startDistance + gap, Math.max(0, distance - 2));
  return {
    from: { x: fromCenter.x + ux * start, y: fromCenter.y + uy * start },
    to: point,
  };
}
