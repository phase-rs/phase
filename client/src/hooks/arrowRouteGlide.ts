import type { Point } from "../components/targeting/arcPath.ts";

/** How long a settled route replacement glides from the old path to the new. */
export const ARROW_ROUTE_GLIDE_MS = 180;

export interface ArcRouteGeometry {
  from: Point;
  control: Point;
  to: Point;
}

/** A route's control point in its chord-local frame: `along` is the fraction
 *  of the chord from `from` to `to`, `offset` the signed perpendicular bow in
 *  px (positive on arcPath's `(-dy, dx)` side). Holding this shape while the
 *  endpoints move translates and stretches the arc without changing its bow. */
export interface ArcRouteShape {
  along: number;
  offset: number;
}

/** Parse the two path shapes arcPath emits: `M x y Q cx cy tx ty` and the
 *  degenerate `M x y L tx ty` (treated as a quadratic with its midpoint). */
export function parseArcRoutePath(d: string): ArcRouteGeometry | null {
  const tokens = d.trim().split(/[\s,]+/);
  if (tokens[0] !== "M" || tokens.length < 6) return null;
  const fromX = Number(tokens[1]);
  const fromY = Number(tokens[2]);
  let controlX: number;
  let controlY: number;
  let toX: number;
  let toY: number;
  if (tokens[3] === "Q" && tokens.length >= 8) {
    controlX = Number(tokens[4]);
    controlY = Number(tokens[5]);
    toX = Number(tokens[6]);
    toY = Number(tokens[7]);
  } else if (tokens[3] === "L") {
    toX = Number(tokens[4]);
    toY = Number(tokens[5]);
    controlX = (fromX + toX) / 2;
    controlY = (fromY + toY) / 2;
  } else {
    return null;
  }
  if (![fromX, fromY, controlX, controlY, toX, toY].every(Number.isFinite)) return null;
  return {
    from: { x: fromX, y: fromY },
    control: { x: controlX, y: controlY },
    to: { x: toX, y: toY },
  };
}

/** Read the control point of a quadratic/straight route relative to its chord. */
export function parseArcRouteShape(d: string): ArcRouteShape | null {
  const parsed = parseArcRoutePath(d);
  if (!parsed) return null;
  const dx = parsed.to.x - parsed.from.x;
  const dy = parsed.to.y - parsed.from.y;
  const length = Math.hypot(dx, dy);
  if (length === 0) return { along: 0.5, offset: 0 };
  const nx = -dy / length;
  const ny = dx / length;
  const controlX = parsed.control.x - parsed.from.x;
  const controlY = parsed.control.y - parsed.from.y;
  return {
    along: (controlX * dx + controlY * dy) / (length * length),
    offset: controlX * nx + controlY * ny,
  };
}

function routeControl(shape: ArcRouteShape, from: Point, to: Point): Point {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const length = Math.hypot(dx, dy);
  if (length === 0) return { x: (from.x + to.x) / 2, y: (from.y + to.y) / 2 };
  const nx = -dy / length;
  const ny = dx / length;
  return {
    x: from.x + dx * shape.along + nx * shape.offset,
    y: from.y + dy * shape.along + ny * shape.offset,
  };
}

/** Rebuild a route from a held chord-local shape at the current endpoints. */
export function projectArcRouteShape(
  shape: ArcRouteShape,
  from: Point,
  to: Point,
): string {
  if (from.x === to.x && from.y === to.y) {
    return `M ${from.x} ${from.y} L ${to.x} ${to.y}`;
  }
  const control = routeControl(shape, from, to);
  return `M ${from.x} ${from.y} Q ${control.x} ${control.y} ${to.x} ${to.y}`;
}

/** Where the path must end for the marker's visible tip to land on `tip`. The
 *  marker projects `tipProjection` past the path end along the route's end
 *  tangent, and the tangent depends on the end through the held bow; solve the
 *  fixed point from `tip`. */
export function arcRouteEndForTip(
  shape: ArcRouteShape,
  from: Point,
  tip: Point,
  tipProjection: number,
): Point {
  if (!(tipProjection > 0)) return tip;
  let end = tip;
  for (let pass = 0; pass < 8; pass++) {
    const control = routeControl(shape, from, end);
    const dx = tip.x - control.x;
    const dy = tip.y - control.y;
    const length = Math.hypot(dx, dy);
    if (length <= tipProjection) return end;
    const next = {
      x: tip.x - (dx / length) * tipProjection,
      y: tip.y - (dy / length) * tipProjection,
    };
    if (Math.hypot(next.x - end.x, next.y - end.y) < 1e-6) return next;
    end = next;
  }
  return end;
}

/** Pull an already-routed path's end back from `tip` along its actual end
 *  tangent by `tipProjection`, so the visible head tip lands on `tip`. */
export function trimArcRouteToTip(
  d: string,
  tip: Point,
  tipProjection: number,
): string {
  if (!(tipProjection > 0)) return d;
  const parsed = parseArcRoutePath(d);
  if (!parsed) return d;
  const dx = tip.x - parsed.control.x;
  const dy = tip.y - parsed.control.y;
  const length = Math.hypot(dx, dy);
  if (length <= tipProjection) return d;
  const end = {
    x: tip.x - (dx / length) * tipProjection,
    y: tip.y - (dy / length) * tipProjection,
  };
  return `M ${parsed.from.x} ${parsed.from.y} Q ${parsed.control.x} ${parsed.control.y} ${end.x} ${end.y}`;
}

/** Pure interpolation of a quadratic arrow path: tail, control and end points
 *  all move linearly by `progress` (callers ease the clock). */
export function interpolateArcRoutePath(fromD: string, toD: string, progress: number): string {
  if (progress <= 0) return fromD;
  if (progress >= 1) return toD;
  const from = parseArcRoutePath(fromD);
  const to = parseArcRoutePath(toD);
  if (!from || !to) return fromD;
  const fromX = from.from.x + (to.from.x - from.from.x) * progress;
  const fromY = from.from.y + (to.from.y - from.from.y) * progress;
  const controlX = from.control.x + (to.control.x - from.control.x) * progress;
  const controlY = from.control.y + (to.control.y - from.control.y) * progress;
  const toX = from.to.x + (to.to.x - from.to.x) * progress;
  const toY = from.to.y + (to.to.y - from.to.y) * progress;
  return `M ${fromX} ${fromY} Q ${controlX} ${controlY} ${toX} ${toY}`;
}

/** Ease-out cubic for route glides: quick departure, soft landing. */
export function easeOutCubic(progress: number): number {
  const t = Math.max(0, Math.min(1, progress));
  return 1 - (1 - t) ** 3;
}
