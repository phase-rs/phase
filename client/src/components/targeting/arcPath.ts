import {
  ARROW_ENDPOINT_GAP,
  ARROW_HEAD_MARKER_HEIGHT,
  ARROW_HEAD_REF_X,
  ARROW_HEAD_TIP_PROJECTION,
  ARROW_QUIET_WIDTH,
  ARROW_UNDER_STROKE_EXTRA,
} from "./arrowVisuals.ts";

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

/** A rectangle in a card's own (unturned) frame, as shares of the card's width
 *  and height measured from its top-left corner. */
export interface CardBand {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** Card-like rectangle an arc should avoid. `id` lets the source and target
 *  cards be ignored; `ids` lists every object a grouped surface (a collapsed
 *  pile representative) stands for, so excluding any covered member excludes
 *  the obstacle too. */
export interface ArcObstacle extends RectLike {
  id?: string | number;
  ids?: readonly (string | number)[];
  /** Bounds of the card's pile count badge in the card's own frame; protected
   *  like the name band and P/T corner so an arrow never draws over the
   *  count control. */
  countBand?: CardBand;
  /** True for a count badge measured as its own obstacle (the bottom-row
   *  overhang badge): it stays protected even when the card it belongs to is
   *  excluded as an arrow endpoint. */
  countOnly?: boolean;
}

/** One other arrow's visible tip, whose painted head this route must avoid. */
export interface ArrowHeadMark {
  x: number;
  y: number;
  /** That arrow's drawn stroke width, which sizes its head marker. */
  strokeWidth: number;
}

export interface RouteArcOptions {
  /** Object ids at either end of the arrow: never treated as obstacles. */
  excludeIds?: readonly (string | number)[];
  /** Drawn stroke width in px (already screen-scaled), used for clearance. */
  strokeWidth?: number;
  /** Attack-tail clearance from the source outline in px (already scaled);
   *  defaults to `ARROW_ENDPOINT_GAP`. */
  gap?: number;
  /** Visible rect the drawn curve and its head must stay inside. */
  bounds?: RectLike;
  /** The marker's tip projection past the path end, so scoring can test the
   *  trimmed path that is actually drawn (see `ArrowRouteRequest`). */
  tipProjection?: number;
  /** Visible tips of the OTHER arrows in the same overlay; each becomes a
   *  protected head footprint. Heads whose tip lies within one head length of
   *  this arrow's own tip are skipped so converging arrows do not shove each
   *  other. */
  otherHeads?: readonly ArrowHeadMark[];
  /** Least bend, as a share of the chord: the arrow always arcs at least this
   *  much, gently, instead of being drawn straight. Block arrows use it so each
   *  reads as its own line from its blocker. 0 (default) is straight-first. */
  minBend?: number;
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

/** Side of the square footprint of an arrow's painted head, in px. */
export function arrowHeadFootprintSize(strokeWidth: number): number {
  return ARROW_HEAD_MARKER_HEIGHT * strokeWidth;
}

/** The other arrows' heads that are far enough from `tip` to be obstacles.
 *  Heads converging on the same point (within one head length) are skipped. */
export function visibleOtherArrowHeads(
  tip: Point,
  strokeWidth: number,
  heads: readonly ArrowHeadMark[],
): ArrowHeadMark[] {
  if (heads.length === 0) return [];
  const ownLength = arrowHeadFootprintSize(strokeWidth);
  const visible: ArrowHeadMark[] = [];
  for (const head of heads) {
    const reach = Math.max(ownLength, arrowHeadFootprintSize(head.strokeWidth));
    if (Math.hypot(head.x - tip.x, head.y - tip.y) <= reach) continue;
    visible.push(head);
  }
  return visible;
}

/** The base path of every combat arrow: a straight line, expressed as a
 *  quadratic whose control point sits at the chord midpoint. */
export function straightArrowPath(from: Point, to: Point): string {
  return pathFromControl(from, to, {
    x: (from.x + to.x) / 2,
    y: (from.y + to.y) / 2,
  });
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

/** Share of a card's height at the top that holds its name bar. */
const NAME_BAND_SHARE = 0.2;
/** Bottom-right corner that holds the P/T box. */
const PT_LEFT_SHARE = 0.6;
const PT_TOP_SHARE = 0.76;

const SCORE_SAMPLE_SPACING = 2;
const MAX_SCORE_SAMPLES = 320;
const SAMPLE_SEGMENTS = 32;
const MAX_SAMPLE_CAPACITY = MAX_SCORE_SAMPLES + 8;
const NEAR_TAIL_DISTANCES = [0, 2, 4, 8] as const;
/** Points of the arrowhead triangle tested against protected bands: its three
 *  vertices, the three edge midpoints and the centroid, as barycentric weights
 *  of (tip, back corner A, back corner B). */
const HEAD_BAND_POINTS: readonly (readonly [number, number, number])[] = [
  [1, 0, 0],
  [0, 1, 0],
  [0, 0, 1],
  [0.5, 0.5, 0],
  [0.5, 0, 0.5],
  [0, 0.5, 0.5],
  [1 / 3, 1 / 3, 1 / 3],
];

interface ObstacleScore {
  /** Samples or painted-head points inside a protected band (a card's name
   *  bar, its P/T box, a pile's count badge or another arrow's head); must be
   *  zero for a route to be clear. Ordinary card art never scores. */
  band: number;
  /** How far the drawn curve or head leaves the visible bounds, grown to
   *  contain the route's endpoints; zero when it fits. The target tip is
   *  unavoidable and measured against the grown box, while the head's back
   *  corners are measured against the original bounds because they depend on
   *  the arrival angle. Crossing art outranks leaving the board; a band
   *  crossing outranks both. */
  out: number;
}

function isBetterScore(candidate: ObstacleScore, best: ObstacleScore | null): boolean {
  if (best === null) return true;
  if (candidate.band !== best.band) return candidate.band < best.band;
  return candidate.out < best.out;
}

function isClearScore(score: ObstacleScore): boolean {
  return score.band === 0 && score.out === 0;
}

function copyScore(target: ObstacleScore, source: ObstacleScore): void {
  target.band = source.band;
  target.out = source.out;
}

// Reused sample buffers: a candidate scores up to 165 points against every
// active obstacle, and allocating arrays per candidate dominated routing.
const sampleX = new Float64Array(MAX_SAMPLE_CAPACITY);
const sampleY = new Float64Array(MAX_SAMPLE_CAPACITY);
const sampleDistances = new Float64Array(MAX_SAMPLE_CAPACITY);
const vertexX = new Float64Array(SAMPLE_SEGMENTS + 1);
const vertexY = new Float64Array(SAMPLE_SEGMENTS + 1);
const vertexDistance = new Float64Array(SAMPLE_SEGMENTS + 1);
let sampleCount = 0;
let sampleMinX = 0;
let sampleMaxX = 0;
let sampleMinY = 0;
let sampleMaxY = 0;

/** Fills the reused sample buffers with roughly equal arc-length points along
 *  a quadratic, tail included, plus explicit looks at the first few pixels
 *  after the tail. Also records the curve's bounding box for pruning. */
function fillQuadraticSamples(from: Point, controlX: number, controlY: number, to: Point): void {
  vertexX[0] = from.x;
  vertexY[0] = from.y;
  vertexDistance[0] = 0;
  let previousX = from.x;
  let previousY = from.y;
  let total = 0;
  for (let index = 1; index <= SAMPLE_SEGMENTS; index++) {
    const t = index / SAMPLE_SEGMENTS;
    const inv = 1 - t;
    const x = inv * inv * from.x + 2 * inv * t * controlX + t * t * to.x;
    const y = inv * inv * from.y + 2 * inv * t * controlY + t * t * to.y;
    total += Math.hypot(x - previousX, y - previousY);
    vertexX[index] = x;
    vertexY[index] = y;
    vertexDistance[index] = total;
    previousX = x;
    previousY = y;
  }
  if (total === 0) {
    sampleCount = 1;
    sampleX[0] = from.x;
    sampleY[0] = from.y;
    sampleMinX = from.x;
    sampleMaxX = from.x;
    sampleMinY = from.y;
    sampleMaxY = from.y;
    return;
  }
  const count = Math.min(
    MAX_SCORE_SAMPLES,
    Math.max(24, Math.ceil(total / SCORE_SAMPLE_SPACING)),
  );
  // Two-way merge of the uniform samples and near-tail samples keeps the
  // distance list sorted without an allocating Array.sort per candidate.
  let uniformIndex = 0;
  let nearIndex = 0;
  let distanceCount = 0;
  let lastDistance = -1;
  const uniformStep = total / count;
  while (uniformIndex <= count || (nearIndex < NEAR_TAIL_DISTANCES.length && NEAR_TAIL_DISTANCES[nearIndex] < total)) {
    const uniformDistance = uniformIndex <= count ? uniformStep * uniformIndex : Infinity;
    const nearDistance = nearIndex < NEAR_TAIL_DISTANCES.length && NEAR_TAIL_DISTANCES[nearIndex] < total
      ? NEAR_TAIL_DISTANCES[nearIndex]
      : Infinity;
    let distance: number;
    if (nearDistance <= uniformDistance) {
      distance = nearDistance;
      nearIndex += 1;
    } else {
      distance = uniformDistance;
      uniformIndex += 1;
    }
    if (!Number.isFinite(distance)) break;
    if (distance - lastDistance < 0.5) continue;
    lastDistance = distance;
    if (distanceCount >= MAX_SAMPLE_CAPACITY) break;
    sampleDistances[distanceCount++] = distance;
  }
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  let segment = 0;
  for (let index = 0; index < distanceCount; index++) {
    const distance = sampleDistances[index];
    while (segment + 1 < SAMPLE_SEGMENTS && vertexDistance[segment + 1] < distance) {
      segment += 1;
    }
    const next = Math.min(segment + 1, SAMPLE_SEGMENTS);
    const span = vertexDistance[next] - vertexDistance[segment];
    const share = span > 0 ? (distance - vertexDistance[segment]) / span : 0;
    const x = vertexX[segment] + (vertexX[next] - vertexX[segment]) * share;
    const y = vertexY[segment] + (vertexY[next] - vertexY[segment]) * share;
    sampleX[index] = x;
    sampleY[index] = y;
    if (x < minX) minX = x;
    if (x > maxX) maxX = x;
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  }
  sampleCount = distanceCount;
  sampleMinX = minX;
  sampleMaxX = maxX;
  sampleMinY = minY;
  sampleMaxY = maxY;
}

/** Half the widest stroke drawn: the main line plus the dark under-stroke.
 *  The under-stroke adds ARROW_UNDER_STROKE_EXTRA at the narrowest base
 *  stroke, so bounding its share from the scaled strokeWidth is conservative
 *  for both quiet and concerning arrows. */
function strokeEnvelope(strokeWidth: number): number {
  return (strokeWidth + ARROW_UNDER_STROKE_EXTRA * (strokeWidth / ARROW_QUIET_WIDTH)) / 2;
}

interface BoundsField {
  left: number;
  top: number;
  right: number;
  bottom: number;
  insetLeft: number;
  insetTop: number;
  insetRight: number;
  insetBottom: number;
}

function activeBounds(bounds: RectLike | undefined, strokeWidth: number): BoundsField | null {
  if (!bounds || bounds.width <= 0 || bounds.height <= 0) return null;
  const right = bounds.left + bounds.width;
  const bottom = bounds.top + bounds.height;
  const inset = strokeEnvelope(strokeWidth);
  return {
    left: bounds.left,
    top: bounds.top,
    right,
    bottom,
    insetLeft: bounds.left + inset,
    insetTop: bounds.top + inset,
    insetRight: right - inset,
    insetBottom: bottom - inset,
  };
}

function outsideDistance(
  x: number,
  y: number,
  left: number,
  top: number,
  right: number,
  bottom: number,
): number {
  const dx = x < left ? left - x : x > right ? x - right : 0;
  const dy = y < top ? top - y : y > bottom ? y - bottom : 0;
  return dx === 0 ? dy : dy === 0 ? dx : Math.hypot(dx, dy);
}

/** The visible bounds grown to include the points an arrow cannot avoid
 *  occupying — its tail and its target point — so `out` measures only
 *  excursions the router could have avoided. Both are grown by the stroke
 *  allowance too, because the curve is tested against the inset centerline
 *  box. The head's back corners are deliberately not included: they depend on
 *  the arrival angle and are checked against the original bounds. */
function expandedBounds(
  bounds: BoundsField,
  from: Point,
  to: Point,
): BoundsField {
  const inset = bounds.insetLeft - bounds.left;
  const left = Math.min(bounds.left, from.x - inset, to.x - inset);
  const top = Math.min(bounds.top, from.y - inset, to.y - inset);
  const right = Math.max(bounds.right, from.x + inset, to.x + inset);
  const bottom = Math.max(bounds.bottom, from.y + inset, to.y + inset);
  if (
    left === bounds.left && top === bounds.top
    && right === bounds.right && bottom === bounds.bottom
  ) {
    return bounds;
  }
  return {
    left,
    top,
    right,
    bottom,
    insetLeft: left + inset,
    insetTop: top + inset,
    insetRight: right - inset,
    insetBottom: bottom - inset,
  };
}

/** Count badge bounds in card-local coordinates relative to the card center. */
interface LocalCountBand {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** An obstacle with its center, rotation and name-band/P-T/count-badge bounds
 *  resolved once. Bands live in the card's own frame: the name bar is the top
 *  of the card before rotation, so a quarter-turned (tapped) card has its name
 *  band on the matching side, its P/T corner at the matching corner and its
 *  count badge at the matching corner. Any other tilt uses the same inverse
 *  rotation, so the in-card test follows the true outline rather than the
 *  axis-aligned bounds. */
interface ObstacleBand {
  left: number;
  top: number;
  right: number;
  bottom: number;
  centerX: number;
  centerY: number;
  cos: number;
  sin: number;
  halfWidth: number;
  halfHeight: number;
  /** Local y (relative to the card center) of the name band's bottom edge. */
  nameBandBottom: number;
  /** Local x/y (relative to the card center) of the P/T box's top-left. */
  ptLeft: number;
  ptTop: number;
  /** Local bounds of the pile count badge, or null when the card has none. */
  countBand: LocalCountBand | null;
}

function activeObstacles(
  obstacles: readonly ArcObstacle[],
  options: RouteArcOptions,
  tip: Point,
): ObstacleBand[] {
  const excluded = new Set((options.excludeIds ?? []).map(String));
  const active: ObstacleBand[] = [];
  for (const obstacle of obstacles) {
    if (obstacle.width <= 0 || obstacle.height <= 0) continue;
    if (!obstacle.countOnly) {
      if (obstacle.id !== undefined && excluded.has(String(obstacle.id))) continue;
      if (obstacle.ids !== undefined && obstacle.ids.some((id) => excluded.has(String(id)))) continue;
    }
    const { left, top, width, height, outline } = obstacle;
    const radians = outline ? (outline.angleDeg * Math.PI) / 180 : 0;
    const halfWidth = (outline ? outline.width : width) / 2;
    const halfHeight = (outline ? outline.height : height) / 2;
    const cardWidth = halfWidth * 2;
    const cardHeight = halfHeight * 2;
    const countBand: LocalCountBand | null = obstacle.countBand
      ? {
        left: -halfWidth + cardWidth * obstacle.countBand.left,
        top: -halfHeight + cardHeight * obstacle.countBand.top,
        right: -halfWidth + cardWidth * obstacle.countBand.right,
        bottom: -halfHeight + cardHeight * obstacle.countBand.bottom,
      }
      : null;
    active.push({
      left,
      top,
      right: left + width,
      bottom: top + height,
      centerX: left + width / 2,
      centerY: top + height / 2,
      cos: Math.cos(radians),
      sin: Math.sin(radians),
      halfWidth,
      halfHeight,
      nameBandBottom: -halfHeight + cardHeight * NAME_BAND_SHARE,
      ptLeft: -halfWidth + cardWidth * PT_LEFT_SHARE,
      ptTop: -halfHeight + cardHeight * PT_TOP_SHARE,
      countBand,
    });
  }
  const strokeWidth = options.strokeWidth ?? ARROW_QUIET_WIDTH;
  for (const head of visibleOtherArrowHeads(tip, strokeWidth, options.otherHeads ?? [])) {
    const half = arrowHeadFootprintSize(head.strokeWidth) / 2;
    active.push({
      left: head.x - half,
      top: head.y - half,
      right: head.x + half,
      bottom: head.y + half,
      centerX: head.x,
      centerY: head.y,
      cos: 1,
      sin: 0,
      halfWidth: half,
      halfHeight: half,
      // The whole head square is one protected band.
      nameBandBottom: half,
      ptLeft: half,
      ptTop: half,
      countBand: null,
    });
  }
  return active;
}

/** Score one candidate curve into `out`. Returns false when `limit` already
 *  proves the candidate cannot beat the kept route. Samples are drawn from the
 *  shared buffers and obstacles whose expanded bounds miss the curve's bounding
 *  box are skipped outright. */
function quadraticObstacleScore(
  from: Point,
  controlX: number,
  controlY: number,
  to: Point,
  obstacles: readonly ObstacleBand[],
  bounds: BoundsField | null,
  strokeWidth: number,
  tipProjection: number,
  out: ObstacleScore,
  limit: ObstacleScore | null,
): boolean {
  if (obstacles.length === 0 && bounds === null) {
    out.band = 0;
    out.out = 0;
    return true;
  }
  // `to` is the visible tip when the caller passes a projection; the drawn
  // path ends this far back along its end tangent, and the marker reaches
  // from that path end to `to`.
  let sampleTo = to;
  const tangentX = to.x - controlX;
  const tangentY = to.y - controlY;
  const tangentLength = Math.hypot(tangentX, tangentY);
  const ux = tangentLength > 0 ? tangentX / tangentLength : 1;
  const uy = tangentLength > 0 ? tangentY / tangentLength : 0;
  if (tipProjection > 0 && tangentLength > tipProjection) {
    sampleTo = {
      x: to.x - ux * tipProjection,
      y: to.y - uy * tipProjection,
    };
  }
  fillQuadraticSamples(from, controlX, controlY, sampleTo);
  const count = sampleCount;
  const minX = sampleMinX;
  const maxX = sampleMaxX;
  const minY = sampleMinY;
  const maxY = sampleMaxY;
  // The head marker extends perpendicular to the end tangent and along it.
  // With a tip projection `to` is the visible tip of the trimmed head; without
  // one the path ends at `to` and the marker projects past it.
  const nx = -uy;
  const ny = ux;
  const half = (ARROW_HEAD_MARKER_HEIGHT / 2) * strokeWidth;
  const pathEndX = to.x - ux * (tipProjection > 0 ? tipProjection : 0);
  const pathEndY = to.y - uy * (tipProjection > 0 ? tipProjection : 0);
  const tipX = pathEndX + ux * ARROW_HEAD_TIP_PROJECTION * strokeWidth;
  const tipY = pathEndY + uy * ARROW_HEAD_TIP_PROJECTION * strokeWidth;
  const baseAX = pathEndX - ux * ARROW_HEAD_REF_X * strokeWidth + nx * half;
  const baseAY = pathEndY - uy * ARROW_HEAD_REF_X * strokeWidth + ny * half;
  const baseBX = pathEndX - ux * ARROW_HEAD_REF_X * strokeWidth - nx * half;
  const baseBY = pathEndY - uy * ARROW_HEAD_REF_X * strokeWidth - ny * half;
  const headMinX = Math.min(tipX, baseAX, baseBX);
  const headMaxX = Math.max(tipX, baseAX, baseBX);
  const headMinY = Math.min(tipY, baseAY, baseBY);
  const headMaxY = Math.max(tipY, baseAY, baseBY);
  let outside = 0;
  if (bounds !== null) {
    const scoredBounds = expandedBounds(bounds, from, to);
    for (let index = 0; index < count; index++) {
      const distance = outsideDistance(
        sampleX[index],
        sampleY[index],
        scoredBounds.insetLeft,
        scoredBounds.insetTop,
        scoredBounds.insetRight,
        scoredBounds.insetBottom,
      );
      if (distance > outside) outside = distance;
    }
    // The tip is unavoidable: when `to` itself is outside, the grown box
    // already contains it, so it never penalises every candidate.
    const tipDistance = outsideDistance(
      tipX, tipY, scoredBounds.left, scoredBounds.top, scoredBounds.right, scoredBounds.bottom,
    );
    if (tipDistance > outside) outside = tipDistance;
    // The back corners depend on the arrival angle, so a steep arrival whose
    // head leaves the board scores worse than a flatter one that keeps it in.
    // When the target point itself is off the board the head cannot be kept
    // in, so the corners are not scored and the smallest offset decides.
    const toInside = to.x >= bounds.left && to.x <= bounds.right
      && to.y >= bounds.top && to.y <= bounds.bottom;
    const backCorners: readonly [number, number][] = toInside ? [
      [baseAX, baseAY],
      [baseBX, baseBY],
    ] : [];
    for (const [x, y] of backCorners) {
      const distance = outsideDistance(
        x, y, bounds.left, bounds.top, bounds.right, bounds.bottom,
      );
      if (distance > outside) outside = distance;
    }
  }
  const scanMinX = Math.min(minX, headMinX);
  const scanMaxX = Math.max(maxX, headMaxX);
  const scanMinY = Math.min(minY, headMinY);
  const scanMaxY = Math.max(maxY, headMaxY);
  let band = 0;
  // The drawn stroke has width: a centreline within half a stroke of a
  // protected band overlaps it, so the band is expanded by the stroke radius
  // before testing.
  const margin = Math.max(1, strokeWidth / 2);
  for (let obstacleIndex = 0; obstacleIndex < obstacles.length; obstacleIndex++) {
    const obstacle = obstacles[obstacleIndex];
    if (
      obstacle.left - margin > scanMaxX || obstacle.right + margin < scanMinX
      || obstacle.top - margin > scanMaxY || obstacle.bottom + margin < scanMinY
    ) {
      continue;
    }
    const {
      centerX, centerY, cos, sin, halfWidth, halfHeight, nameBandBottom, ptLeft, ptTop, countBand,
    } = obstacle;
    const expandedHalfWidth = halfWidth + margin;
    const expandedHalfHeight = halfHeight + margin;
    for (let index = 0; index < count; index++) {
      const dx = sampleX[index] - centerX;
      const dy = sampleY[index] - centerY;
      const localX = dx * cos + dy * sin;
      const localY = -dx * sin + dy * cos;
      if (Math.abs(localX) > expandedHalfWidth || Math.abs(localY) > expandedHalfHeight) continue;
      const inNameBand = localY <= nameBandBottom + margin;
      const inPtBox = localX >= ptLeft - margin && localY >= ptTop - margin;
      const inCountBand = countBand !== null
        && localX >= countBand.left - margin && localX <= countBand.right + margin
        && localY >= countBand.top - margin && localY <= countBand.bottom + margin;
      if (inNameBand || inPtBox || inCountBand) band += 1;
    }
    // The painted head can sit over a protected band even when the centreline
    // misses it; test the marker footprint too.
    for (let headIndex = 0; headIndex < HEAD_BAND_POINTS.length; headIndex++) {
      const point = HEAD_BAND_POINTS[headIndex];
      const headX = tipX * point[0] + baseAX * point[1] + baseBX * point[2];
      const headY = tipY * point[0] + baseAY * point[1] + baseBY * point[2];
      const dx = headX - centerX;
      const dy = headY - centerY;
      const localX = dx * cos + dy * sin;
      const localY = -dx * sin + dy * cos;
      if (Math.abs(localX) > expandedHalfWidth || Math.abs(localY) > expandedHalfHeight) continue;
      const inNameBand = localY <= nameBandBottom + margin;
      const inPtBox = localX >= ptLeft - margin && localY >= ptTop - margin;
      const inCountBand = countBand !== null
        && localX >= countBand.left - margin && localX <= countBand.right + margin
        && localY >= countBand.top - margin && localY <= countBand.bottom + margin;
      if (inNameBand || inPtBox || inCountBand) band += 1;
    }
    if (
      limit !== null
      && (band > limit.band || (band === limit.band && outside >= limit.out))
    ) {
      out.band = band;
      out.out = outside;
      return false;
    }
  }
  out.band = band;
  out.out = outside;
  return true;
}

/** A gentle bend never offsets the control point past this share of the
 *  chord: one quadratic on one side, never an S-curve. */
const MAX_BEND_SHARE = 0.3;
/** Resolution of the smallest-clearing-offset search between 0 and the cap. */
const BEND_STEPS = 32;

/**
 * Combat-arrow path: straight unless a protected band forces one gentle bend.
 *
 * The base path is `straightArrowPath` (control at the chord midpoint). It is
 * kept whenever the straight line's centreline and painted head cross no
 * protected band — a card's name bar, its P/T box, a pile's count badge or
 * another arrow's head — and stay inside `bounds`. Ordinary card art is not a
 * reason to bend. When blocked, perpendicular control offsets are tried from
 * small to {@link MAX_BEND_SHARE} of the chord on both sides; the smallest
 * offset that clears every band and the bounds wins. If none clears, the
 * fewest band crossings wins, then in-bounds, then the smaller offset.
 * Endpoints are never moved — `trimArrowEndpoints` stays the single authority
 * for where an arrow starts and stops (for a tail that may move along the
 * source's edge see {@link routeAttackArrow}).
 */
export function routeArc(
  from: Point,
  to: Point,
  obstacles: readonly ArcObstacle[] = [],
  options: RouteArcOptions = {},
): string {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const dist = Math.sqrt(dx * dx + dy * dy);
  if (dist === 0) {
    return `M ${from.x} ${from.y} L ${to.x} ${to.y}`;
  }
  const active = activeObstacles(obstacles, options, to);
  const strokeWidth = options.strokeWidth ?? ARROW_QUIET_WIDTH;
  const bounds = activeBounds(options.bounds, strokeWidth);
  const cap = dist * MAX_BEND_SHARE;
  const least = Math.min(cap, dist * Math.max(0, options.minBend ?? 0));
  if (least > 0) return routeBent(from, to, dist, least, cap, active, bounds, strokeWidth, options.tipProjection ?? 0);
  if (active.length === 0 && bounds === null) return straightArrowPath(from, to);

  const tipProjection = options.tipProjection ?? 0;
  const candidateScore: ObstacleScore = { band: 0, out: 0 };
  const bestScore: ObstacleScore = { band: 0, out: 0 };
  const straight = { x: (from.x + to.x) / 2, y: (from.y + to.y) / 2 };
  quadraticObstacleScore(
    from, straight.x, straight.y, to, active, bounds, strokeWidth, tipProjection,
    candidateScore, null,
  );
  copyScore(bestScore, candidateScore);
  let bestControlX = straight.x;
  let bestControlY = straight.y;
  if (isClearScore(bestScore)) return pathFromControl(from, to, straight);

  for (let step = 1; step <= BEND_STEPS; step++) {
    const offset = (cap * step) / BEND_STEPS;
    for (const side of [1, -1] as const) {
      const control = controlPoint(from, to, dist, offset, side);
      if (!quadraticObstacleScore(
        from, control.x, control.y, to, active, bounds, strokeWidth, tipProjection,
        candidateScore, bestScore,
      )) {
        continue;
      }
      if (!isBetterScore(candidateScore, bestScore)) continue;
      copyScore(bestScore, candidateScore);
      bestControlX = control.x;
      bestControlY = control.y;
      if (isClearScore(bestScore)) return pathFromControl(from, to, control);
    }
  }
  return pathFromControl(from, to, { x: bestControlX, y: bestControlY });
}

/** One candidate route's path and obstacle score. */
interface CandidateRoute {
  d: string;
  band: number;
  out: number;
}

function isBetterBandOut(
  band: number,
  out: number,
  bestBand: number,
  bestOut: number,
): boolean {
  if (band !== bestBand) return band < bestBand;
  return out < bestOut;
}

/** One gentle bend of at least `least` px, swept up to `cap` on both sides
 *  until the curve clears the protected bands; the clearest candidate wins
 *  when none is clear. The first side tried bows the line up and away from the
 *  chord's lower side, so arrows rising from a row arc over it. */
function routeBentResult(
  from: Point,
  to: Point,
  dist: number,
  least: number,
  cap: number,
  active: readonly ObstacleBand[],
  bounds: BoundsField | null,
  strokeWidth: number,
  tipProjection: number,
): CandidateRoute {
  const candidateScore: ObstacleScore = { band: 0, out: 0 };
  const sides: readonly (1 | -1)[] = to.x >= from.x ? [-1, 1] : [1, -1];
  const steps = Math.max(1, BEND_STEPS);
  let hasBest = false;
  let bestBand = 0;
  let bestOut = 0;
  let bestD: string | null = null;
  for (let step = 0; step <= steps; step++) {
    const offset = least + ((cap - least) * step) / steps;
    for (const side of sides) {
      const control = controlPoint(from, to, dist, offset, side);
      quadraticObstacleScore(
        from, control.x, control.y, to, active, bounds, strokeWidth, tipProjection,
        candidateScore, null,
      );
      const d = pathFromControl(from, to, control);
      if (isClearScore(candidateScore)) return { d, band: 0, out: 0 };
      if (!hasBest || isBetterBandOut(candidateScore.band, candidateScore.out, bestBand, bestOut)) {
        hasBest = true;
        bestBand = candidateScore.band;
        bestOut = candidateScore.out;
        bestD = d;
      }
    }
  }
  return {
    d: bestD ?? pathFromControl(from, to, controlPoint(from, to, dist, least, sides[0])),
    band: bestBand,
    out: bestOut,
  };
}

/** Straight-first one-gentle-bend search on a fixed tail, matching
 *  {@link routeArc}'s default (no `minBend`) search. */
function routeStraightFirstResult(
  from: Point,
  to: Point,
  dist: number,
  cap: number,
  active: readonly ObstacleBand[],
  bounds: BoundsField | null,
  strokeWidth: number,
  tipProjection: number,
): CandidateRoute {
  const candidateScore: ObstacleScore = { band: 0, out: 0 };
  const straight = { x: (from.x + to.x) / 2, y: (from.y + to.y) / 2 };
  quadraticObstacleScore(
    from, straight.x, straight.y, to, active, bounds, strokeWidth, tipProjection,
    candidateScore, null,
  );
  if (isClearScore(candidateScore)) {
    return { d: pathFromControl(from, to, straight), band: 0, out: 0 };
  }
  let bestBand = candidateScore.band;
  let bestOut = candidateScore.out;
  let bestD = pathFromControl(from, to, straight);
  for (let step = 1; step <= BEND_STEPS; step++) {
    const offset = (cap * step) / BEND_STEPS;
    for (const side of [1, -1] as const) {
      const control = controlPoint(from, to, dist, offset, side);
      quadraticObstacleScore(
        from, control.x, control.y, to, active, bounds, strokeWidth, tipProjection,
        candidateScore, null,
      );
      const d = pathFromControl(from, to, control);
      if (isClearScore(candidateScore)) return { d, band: 0, out: 0 };
      if (isBetterBandOut(candidateScore.band, candidateScore.out, bestBand, bestOut)) {
        bestBand = candidateScore.band;
        bestOut = candidateScore.out;
        bestD = d;
      }
    }
  }
  return { d: bestD, band: bestBand, out: bestOut };
}

function routeBent(
  from: Point,
  to: Point,
  dist: number,
  least: number,
  cap: number,
  active: readonly ObstacleBand[],
  bounds: BoundsField | null,
  strokeWidth: number,
  tipProjection: number,
): string {
  return routeBentResult(
    from, to, dist, least, cap, active, bounds, strokeWidth, tipProjection,
  ).d;
}

/** Result of routing an attack arrow: the SVG path and where its tail starts. */
export interface AttackArrowRoute {
  d: string;
  from: Point;
}

/** Where an attack arrow may leave its source box: the aimed tail the line
 *  used before, plus the source's other lower edges, each `gap` outside the
 *  visible outline (the turned card when it has one, not its axis-aligned
 *  bounds). */
function attackTailCandidates(source: RectLike, to: Point, gap: number): Point[] {
  const centerX = source.left + source.width / 2;
  const centerY = source.top + source.height / 2;
  const outline = source.outline;
  const halfWidth = (outline ? outline.width : source.width) / 2;
  const halfHeight = (outline ? outline.height : source.height) / 2;
  const radians = outline ? (outline.angleDeg * Math.PI) / 180 : 0;
  const cos = Math.cos(radians);
  const sin = Math.sin(radians);
  const onOutline = (localX: number, localY: number): Point => outline
    ? { x: centerX + localX * cos - localY * sin, y: centerY + localX * sin + localY * cos }
    : { x: centerX + localX, y: centerY + localY };
  const candidates: Point[] = [
    trimArrowToPoint(source, to, gap).from,
    onOutline(0, halfHeight + gap),
    onOutline(-halfWidth - gap, 0),
    onOutline(halfWidth + gap, 0),
    onOutline(-halfWidth - gap, halfHeight + gap),
    onOutline(halfWidth + gap, halfHeight + gap),
  ];
  const unique: Point[] = [];
  for (const point of candidates) {
    if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) continue;
    if (unique.some((seen) => Math.hypot(seen.x - point.x, seen.y - point.y) < 1)) continue;
    unique.push(point);
  }
  return unique;
}

/**
 * Attack-arrow route that also chooses where the tail leaves its source box.
 *
 * Every candidate tail (the aimed edge point, the bottom-centre, the left and
 * right edges at mid-height and the bottom corners, all one
 * `ARROW_ENDPOINT_GAP` outside the visible outline) is tried with the same
 * straight-first, one-gentle-bend rule as {@link routeArc}. A straight line
 * from the aimed tail returns at once when it is clear; otherwise the first
 * clear tail (straight before any bend) wins, and among non-clear routes the
 * fewest band crossings, then in-bounds, then the smallest control offset
 * wins. Any route with no protected-band crossing beats every route with one.
 */
export function routeAttackArrow(
  source: RectLike,
  to: Point,
  obstacles: readonly ArcObstacle[] = [],
  options: RouteArcOptions = {},
): AttackArrowRoute {
  const tails = attackTailCandidates(source, to, options.gap ?? ARROW_ENDPOINT_GAP);
  const active = activeObstacles(obstacles, options, to);
  if (tails.length === 0) {
    const from = { x: source.left + source.width / 2, y: source.top + source.height / 2 };
    return { d: `M ${from.x} ${from.y} L ${to.x} ${to.y}`, from };
  }
  const strokeWidth = options.strokeWidth ?? ARROW_QUIET_WIDTH;
  const bounds = activeBounds(options.bounds, strokeWidth);
  const tipProjection = options.tipProjection ?? 0;
  const candidateScore: ObstacleScore = { band: 0, out: 0 };
  const bestScore: ObstacleScore = { band: 0, out: 0 };
  let hasBest = false;
  let bestFrom: Point | null = null;
  let bestControlX = 0;
  let bestControlY = 0;
  let bestOffset = Number.POSITIVE_INFINITY;
  let bestClearOffset = Number.POSITIVE_INFINITY;

  const geometries: { from: Point; dist: number }[] = [];
  for (const from of tails) {
    const dx = to.x - from.x;
    const dy = to.y - from.y;
    const dist = Math.sqrt(dx * dx + dy * dy);
    if (dist === 0) continue;
    geometries.push({ from, dist });
  }

  // Phase 1: every tail's straight line (control at the chord midpoint). The
  // first clear one wins, so the aimed tail wins whenever its line is clear.
  for (const { from } of geometries) {
    const controlX = (from.x + to.x) / 2;
    const controlY = (from.y + to.y) / 2;
    quadraticObstacleScore(
      from, controlX, controlY, to, active, bounds, strokeWidth, tipProjection,
      candidateScore, null,
    );
    if (isClearScore(candidateScore)) {
      return { d: pathFromControl(from, to, { x: controlX, y: controlY }), from };
    }
    if (!hasBest || isBetterScore(candidateScore, bestScore)) {
      hasBest = true;
      copyScore(bestScore, candidateScore);
      bestFrom = from;
      bestControlX = controlX;
      bestControlY = controlY;
      bestOffset = 0;
    }
  }

  // Phase 2: no straight tail is clear. Search gentle bends on every tail,
  // smallest control offset first; once a clear bend is found, only smaller
  // offsets can beat it.
  for (const { from, dist } of geometries) {
    const cap = dist * MAX_BEND_SHARE;
    let cleared = false;
    for (let step = 1; step <= BEND_STEPS && !cleared; step++) {
      const offset = (cap * step) / BEND_STEPS;
      if (offset >= bestClearOffset) break;
      for (const side of [1, -1] as const) {
        const control = controlPoint(from, to, dist, offset, side);
        quadraticObstacleScore(
          from, control.x, control.y, to, active, bounds, strokeWidth, tipProjection,
          candidateScore, null,
        );
        const clear = isClearScore(candidateScore);
        if (
          !hasBest
          || isBetterScore(candidateScore, bestScore)
          || (candidateScore.band === bestScore.band
            && candidateScore.out === bestScore.out
            && offset < bestOffset)
        ) {
          hasBest = true;
          copyScore(bestScore, candidateScore);
          bestFrom = from;
          bestControlX = control.x;
          bestControlY = control.y;
          bestOffset = offset;
        }
        if (clear) {
          bestClearOffset = offset;
          cleared = true;
          break;
        }
      }
    }
  }
  if (!hasBest || bestFrom === null) {
    return { d: straightArrowPath(tails[0], to), from: tails[0] };
  }
  return { d: pathFromControl(bestFrom, to, { x: bestControlX, y: bestControlY }), from: bestFrom };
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

/** Least gap between the heads of blockers landing on one attacker, in px
 *  before screen scaling. */
export const BLOCK_HEAD_SPACING = 24;
/** Share of the attacker's height above its facing edge where a block arrow
 *  lands: inside the lower card, on the art, clear of the P/T box in the
 *  corner and of the attack arrow leaving that edge. */
export const BLOCK_LANDING_DEPTH = 1 / 3;

/** A block arrow's ends. It leaves the blocker at the centre of its edge that
 *  faces the attacker, `gap` outside the visible outline (the turned card when
 *  it has one), and lands inside the attacker, a third of its height in from
 *  its facing edge. When `count` blockers land on one attacker, the `index`-th
 *  head is spread across its middle, `spacing` px or more apart (ordered as the
 *  caller orders the blockers, left to right, so the lines do not cross).
 *  Cards side by side, with no facing top or bottom edge, keep the facing edges
 *  along the line between their centres; several heads into one box then spread
 *  down its side edge, `spacing` px or more apart. */
export function blockArrowEndpoints(
  from: RectLike,
  to: RectLike,
  gap: number = ARROW_ENDPOINT_GAP,
  index = 0,
  count = 1,
  spacing: number = BLOCK_HEAD_SPACING,
): { from: Point; to: Point } {
  const above = to.top + to.height <= from.top;
  const below = to.top >= from.top + from.height;
  if (!above && !below) {
    // Side by side: the heads arrive through the attacker's side edge, so
    // several blocks into one box spread down that edge instead of across it.
    const ends = trimArrowEndpoints(from, to, gap, CLOSE_ANCHOR_REACH);
    if (count <= 1) return ends;
    // The side the heads arrive through is as tall as the box shows on screen:
    // a turned card's measured bounds, not its portrait height, and only the
    // part a scrolling pane leaves visible.
    const height = to.height;
    const sideStep = Math.max(spacing, (height * 0.6) / (count - 1));
    const sideSpread = Math.min(sideStep, (height * 0.8) / (count - 1));
    const half = (sideSpread * (count - 1)) / 2;
    // Keep every head inside the side, a tenth of its height in from each end.
    const inset = height * 0.1;
    const centerY = Math.min(
      Math.max(ends.to.y, to.top + inset + half),
      to.top + to.height - inset - half,
    );
    return {
      from: ends.from,
      to: { x: ends.to.x, y: centerY + (index - (count - 1) / 2) * sideSpread },
    };
  }
  const direction = above ? -1 : 1;
  const fromCenter = centerOf(from);
  const toCenter = centerOf(to);
  const reach = edgeDistance(to, 0, -direction);
  const width = to.outline ? to.outline.width : to.width;
  // Spread across the middle 60% of the card, never closer than `spacing`.
  const step = count > 1 ? Math.max(spacing, (width * 0.6) / (count - 1)) : 0;
  const spread = Math.min(step, count > 1 ? (width * 0.8) / (count - 1) : 0);
  const shift = (index - (count - 1) / 2) * spread;
  return {
    from: { x: fromCenter.x, y: fromCenter.y + direction * (edgeDistance(from, 0, direction) + gap) },
    to: { x: toCenter.x + shift, y: toCenter.y - direction * reach * (1 - 2 * BLOCK_LANDING_DEPTH) },
  };
}

/** Where a block arrow may leave its source box: the block endpoints' `from`
 *  (the centre of the edge facing the target), the quarter-width point on that
 *  edge toward the target side, and — when the target is more to the side than
 *  above or below — the upper part of the facing side edge. Each candidate
 *  sits `gap` outside the visible outline (the turned card when it has one). */
export function blockArrowTailCandidates(
  source: RectLike,
  from: Point,
  to: Point,
  gap: number = ARROW_ENDPOINT_GAP,
): Point[] {
  const centerX = source.left + source.width / 2;
  const centerY = source.top + source.height / 2;
  const outline = source.outline;
  const halfWidth = (outline ? outline.width : source.width) / 2;
  const halfHeight = (outline ? outline.height : source.height) / 2;
  const radians = outline ? (outline.angleDeg * Math.PI) / 180 : 0;
  const cos = Math.cos(radians);
  const sin = Math.sin(radians);
  const onOutline = (localX: number, localY: number): Point => outline
    ? { x: centerX + localX * cos - localY * sin, y: centerY + localX * sin + localY * cos }
    : { x: centerX + localX, y: centerY + localY };
  const dx = to.x - centerX;
  const dy = to.y - centerY;
  const localX = dx * cos + dy * sin;
  const localY = -dx * sin + dy * cos;
  const side = localX >= 0 ? 1 : -1;
  const candidates: Point[] = [from];
  // Points on the edge facing the target: centre (`from`) and a quarter of the
  // width toward the target side when the facing edge is the top or bottom.
  if (localY <= -halfHeight || localY >= halfHeight) {
    const direction = localY < 0 ? -1 : 1;
    // Quarter of the card width = half of the half-width.
    candidates.push(onOutline(side * halfWidth * 0.5, direction * (halfHeight + gap)));
    // Near the corner toward the target, still on the facing edge.
    candidates.push(onOutline(side * halfWidth * 0.85, direction * (halfHeight + gap)));
  }
  // Upper part of the side edge facing the target when the target is more to
  // the side than above or below; kept below the top name band.
  if (Math.abs(localX) > Math.abs(localY)) {
    candidates.push(onOutline(side * (halfWidth + gap), -halfHeight * 0.5));
  }
  const unique: Point[] = [];
  for (const point of candidates) {
    if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) continue;
    if (unique.some((seen) => Math.hypot(seen.x - point.x, seen.y - point.y) < 1)) continue;
    unique.push(point);
  }
  return unique;
}

/** A block arrow may bow a little further than an attack arrow, so it can arc over a row of cards. */
const BLOCK_MAX_BEND_SHARE = 0.4;

/** Result of routing a block arrow: the SVG path and where its tail starts. */
export interface BlockArrowRoute {
  d: string;
  from: Point;
}

/**
 * Block-arrow route that chooses where the tail leaves its source box.
 *
 * Every candidate tail from {@link blockArrowTailCandidates} is routed with the
 * same minimum bend (`options.minBend`) and obstacle scoring as the rest of the
 * router. The plain centre tail is tried first, so an ordinary unobstructed
 * block keeps the tail it had before; the first clear route wins, otherwise
 * the best score (fewest protected-band crossings, then leaving the bounds).
 */
export function routeBlockArrow(
  source: RectLike,
  from: Point,
  to: Point,
  obstacles: readonly ArcObstacle[] = [],
  options: RouteArcOptions = {},
): BlockArrowRoute {
  const gap = options.gap ?? ARROW_ENDPOINT_GAP;
  const tails = blockArrowTailCandidates(source, from, to, gap);
  const active = activeObstacles(obstacles, options, to);
  const strokeWidth = options.strokeWidth ?? ARROW_QUIET_WIDTH;
  const bounds = activeBounds(options.bounds, strokeWidth);
  const tipProjection = options.tipProjection ?? 0;
  const minBend = Math.max(0, options.minBend ?? 0);
  let hasBest = false;
  let bestBand = 0;
  let bestOut = 0;
  let bestD = "";
  let bestFrom: Point = from;
  for (const tail of tails) {
    const dx = to.x - tail.x;
    const dy = to.y - tail.y;
    const dist = Math.sqrt(dx * dx + dy * dy);
    if (dist === 0) continue;
    const cap = dist * BLOCK_MAX_BEND_SHARE;
    const least = Math.min(cap, dist * minBend);
    const route = least > 0
      ? routeBentResult(
        tail, to, dist, least, cap, active, bounds, strokeWidth, tipProjection,
      )
      : routeStraightFirstResult(
        tail, to, dist, cap, active, bounds, strokeWidth, tipProjection,
      );
    if (route.band === 0 && route.out === 0) return { d: route.d, from: tail };
    if (!hasBest || isBetterBandOut(route.band, route.out, bestBand, bestOut)) {
      hasBest = true;
      bestBand = route.band;
      bestOut = route.out;
      bestD = route.d;
      bestFrom = tail;
    }
  }
  if (!hasBest) return { d: straightArrowPath(from, to), from };
  return { d: bestD, from: bestFrom };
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
