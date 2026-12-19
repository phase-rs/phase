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

/** Share of a card's height at the top that holds its name bar. */
const NAME_BAND_SHARE = 0.2;
/** Bottom-right corner that holds the P/T box. */
const PT_LEFT_SHARE = 0.6;
const PT_TOP_SHARE = 0.76;

const SCORE_SAMPLE_SPACING = 4;
const MAX_SCORE_SAMPLES = 160;
const SAMPLE_SEGMENTS = 32;
const MAX_SAMPLE_CAPACITY = MAX_SCORE_SAMPLES + 8;
const NEAR_TAIL_DISTANCES = [0, 2, 4, 8] as const;
/** Cards near the target cannot be routed away from: the final stretch is the
 *  arrival zone, where near-band/cover penalties are ignored so a route that
 *  is clean everywhere else still exits early. */
const ARRIVAL_ZONE_PX = 24;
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
  /** Samples inside a name band, P/T corner or pile count badge; must be zero
   *  for any route to beat one that has a crossing. */
  band: number;
  /** How far the drawn curve or head leaves the visible bounds, grown to
   *  contain the route's endpoints; zero when it fits. The target tip is
   *  unavoidable and measured against the grown box, while the head's back
   *  corners are measured against the original bounds because they depend on
   *  the arrival angle. An out-of-bounds route ranks below every in-bounds
   *  route that only crosses art, but above one that crosses a name band or
   *  P/T corner. */
  out: number;
  /** Samples only within the head's clearance of a name band, P/T corner or
   *  pile count badge. */
  nearBand: number;
  /** Samples landing anywhere on an obstacle, bands included. */
  cover: number;
}

function isBetterScore(candidate: ObstacleScore, best: ObstacleScore | null): boolean {
  if (best === null) return true;
  if (candidate.band !== best.band) return candidate.band < best.band;
  if (candidate.out !== best.out) return candidate.out < best.out;
  if (candidate.nearBand !== best.nearBand) return candidate.nearBand < best.nearBand;
  return candidate.cover < best.cover;
}

function isClearScore(score: ObstacleScore): boolean {
  return score.band === 0 && score.out === 0 && score.nearBand === 0 && score.cover === 0;
}

function copyScore(target: ObstacleScore, source: ObstacleScore): void {
  target.band = source.band;
  target.out = source.out;
  target.nearBand = source.nearBand;
  target.cover = source.cover;
}

// Reused sample buffers: a candidate scores up to 165 points against every
// active obstacle, and allocating arrays per candidate dominated routing.
const sampleX = new Float64Array(MAX_SAMPLE_CAPACITY);
const sampleY = new Float64Array(MAX_SAMPLE_CAPACITY);
const sampleRemaining = new Float64Array(MAX_SAMPLE_CAPACITY);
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
    sampleRemaining[0] = 0;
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
    sampleRemaining[index] = total - distance;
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

function clearanceFor(strokeWidth: number): number {
  return Math.max(2, (ARROW_HEAD_MARKER_HEIGHT / 2) * strokeWidth);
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
  clearance: number,
  bounds: BoundsField | null,
  strokeWidth: number,
  tipProjection: number,
  out: ObstacleScore,
  limit: ObstacleScore | null,
): boolean {
  if (obstacles.length === 0 && bounds === null) {
    out.band = 0;
    out.out = 0;
    out.nearBand = 0;
    out.cover = 0;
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
    // in, so the corners are not scored and cover decides the route.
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
  let nearBand = 0;
  let cover = 0;
  for (let obstacleIndex = 0; obstacleIndex < obstacles.length; obstacleIndex++) {
    const obstacle = obstacles[obstacleIndex];
    if (
      obstacle.left - clearance > scanMaxX || obstacle.right + clearance < scanMinX
      || obstacle.top - clearance > scanMaxY || obstacle.bottom + clearance < scanMinY
    ) {
      continue;
    }
    const {
      centerX, centerY, cos, sin, halfWidth, halfHeight, nameBandBottom, ptLeft, ptTop, countBand,
    } = obstacle;
    const expandedWidth = halfWidth + clearance;
    const expandedHeight = halfHeight + clearance;
    for (let index = 0; index < count; index++) {
      const dx = sampleX[index] - centerX;
      const dy = sampleY[index] - centerY;
      const localX = dx * cos + dy * sin;
      const localY = -dx * sin + dy * cos;
      if (Math.abs(localX) > expandedWidth || Math.abs(localY) > expandedHeight) continue;
      const onCard = Math.abs(localX) <= halfWidth && Math.abs(localY) <= halfHeight;
      const inNameBand = onCard && localY <= nameBandBottom;
      const inPtBox = onCard && localX >= ptLeft && localY >= ptTop;
      const inCountBand = countBand !== null && onCard
        && localX >= countBand.left && localX <= countBand.right
        && localY >= countBand.top && localY <= countBand.bottom;
      const arrival = sampleRemaining[index] <= ARRIVAL_ZONE_PX;
      if (inNameBand || inPtBox || inCountBand) {
        band += 1;
        if (!arrival) cover += 1;
        continue;
      }
      if (arrival) continue;
      cover += 1;
      const nearNameBand = localY <= nameBandBottom + clearance;
      const nearPtBox = localX >= ptLeft - clearance && localY >= ptTop - clearance;
      const nearCountBand = countBand !== null
        && localX >= countBand.left - clearance && localX <= countBand.right + clearance
        && localY >= countBand.top - clearance && localY <= countBand.bottom + clearance;
      if (nearNameBand || nearPtBox || nearCountBand) nearBand += 1;
    }
    // The painted head can sit over a protected band even when the centreline
    // misses it; test the marker footprint too. The arrival-zone exemption
    // still applies to ordinary art coverage, never to these bands.
    for (let headIndex = 0; headIndex < HEAD_BAND_POINTS.length; headIndex++) {
      const point = HEAD_BAND_POINTS[headIndex];
      const headX = tipX * point[0] + baseAX * point[1] + baseBX * point[2];
      const headY = tipY * point[0] + baseAY * point[1] + baseBY * point[2];
      const dx = headX - centerX;
      const dy = headY - centerY;
      const localX = dx * cos + dy * sin;
      const localY = -dx * sin + dy * cos;
      if (Math.abs(localX) > halfWidth || Math.abs(localY) > halfHeight) continue;
      const inNameBand = localY <= nameBandBottom;
      const inPtBox = localX >= ptLeft && localY >= ptTop;
      const inCountBand = countBand !== null
        && localX >= countBand.left && localX <= countBand.right
        && localY >= countBand.top && localY <= countBand.bottom;
      if (inNameBand || inPtBox || inCountBand) band += 1;
    }
    if (
      limit !== null
      && (band > limit.band
        || (band === limit.band && (
          outside > limit.out
          || (outside === limit.out && nearBand > limit.nearBand)
          || (outside === limit.out && nearBand === limit.nearBand && cover >= limit.cover)
        )))
    ) {
      out.band = band;
      out.out = outside;
      out.nearBand = nearBand;
      out.cover = cover;
      return false;
    }
  }
  out.band = band;
  out.out = outside;
  out.nearBand = nearBand;
  out.cover = cover;
  return true;
}

/** Control points tried per tail: the base bow, then a dense sweep of
 *  perpendicular offsets across the full bow range at three positions along
 *  the chord. The sweep is dense enough that at least one bow lands inside a
 *  ~20px gap between neighbouring cards. */
const CHORD_SHARES = [0.5, 0.3, 0.7] as const;
const OFFSET_STEPS = 24;

/** Visit the dense bow candidates without allocating a control Point per
 *  candidate. The base bow (chordShare 0.5, offset baseOffset) is skipped
 *  because callers score it first. The visitor returns true to stop. */
function sweepControls(
  from: Point,
  to: Point,
  dist: number,
  baseOffset: number,
  visit: (controlX: number, controlY: number) => boolean,
): void {
  const maxOffset = Math.min(320, dist * 0.75);
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const nx = -dy / dist;
  const ny = dx / dist;
  const baseControlX = from.x + dx * 0.5 + nx * baseOffset;
  const baseControlY = from.y + dy * 0.5 + ny * baseOffset;
  for (const chordShare of CHORD_SHARES) {
    for (let step = 0; step <= OFFSET_STEPS; step++) {
      const offset = -maxOffset + (2 * maxOffset * step) / OFFSET_STEPS;
      const controlX = from.x + dx * chordShare + nx * offset;
      const controlY = from.y + dy * chordShare + ny * offset;
      if (
        Math.abs(chordShare - 0.5) < 1e-9
        && Math.abs(controlX - baseControlX) < 1e-6
        && Math.abs(controlY - baseControlY) < 1e-6
      ) {
        continue;
      }
      if (visit(controlX, controlY)) return;
    }
    const controlX = from.x + dx * chordShare + nx * baseOffset;
    const controlY = from.y + dy * chordShare + ny * baseOffset;
    if (
      Math.abs(chordShare - 0.5) < 1e-9
      && Math.abs(controlX - baseControlX) < 1e-6
      && Math.abs(controlY - baseControlY) < 1e-6
    ) {
      continue;
    }
    if (visit(controlX, controlY)) return;
  }
}

/**
 * Curved arrow path that bows around card obstacles where it can.
 *
 * The base arc is the same quadratic `getArcPath` draws. When it crosses a
 * card, larger bows on either side are sampled against the card rects and the
 * least-covering one wins; name-band, P/T-corner and pile count badge
 * crossings outrank art coverage. The source and target cards are never
 * obstacles. With no obstacle
 * hit the base arc is returned unchanged. Endpoints are never moved —
 * `trimArrowEndpoints` stays the single authority for where an arrow starts
 * and stops (for a tail that may move along the source's edge see
 * {@link routeAttackArrow}).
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
  const baseOffset = Math.min(80, dist * 0.3);
  const active = activeObstacles(obstacles, options);
  const strokeWidth = options.strokeWidth ?? ARROW_QUIET_WIDTH;
  const bounds = activeBounds(options.bounds, strokeWidth);
  const baseControl = controlPoint(from, to, dist, baseOffset, 1);
  if (active.length === 0 && bounds === null) return pathFromControl(from, to, baseControl);

  // Clear the full arrowhead width, not only the stroke, so the head never
  // sits on a name bar either. The head's size is in stroke-width units.
  const clearance = clearanceFor(strokeWidth);
  const tipProjection = options.tipProjection ?? 0;
  const candidateScore: ObstacleScore = { band: 0, out: 0, nearBand: 0, cover: 0 };
  const bestScore: ObstacleScore = { band: 0, out: 0, nearBand: 0, cover: 0 };
  let bestControlX = baseControl.x;
  let bestControlY = baseControl.y;
  if (quadraticObstacleScore(
    from, baseControl.x, baseControl.y, to, active, clearance, bounds, strokeWidth, tipProjection,
    candidateScore, null,
  )) {
    copyScore(bestScore, candidateScore);
    if (isClearScore(bestScore)) return pathFromControl(from, to, baseControl);
  }
  sweepControls(from, to, dist, baseOffset, (controlX, controlY) => {
    if (!quadraticObstacleScore(
      from, controlX, controlY, to, active, clearance, bounds, strokeWidth, tipProjection,
      candidateScore, bestScore,
    )) {
      return false;
    }
    if (!isBetterScore(candidateScore, bestScore)) return false;
    copyScore(bestScore, candidateScore);
    bestControlX = controlX;
    bestControlY = controlY;
    return isClearScore(candidateScore);
  });
  return pathFromControl(from, to, { x: bestControlX, y: bestControlY });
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
 * `ARROW_ENDPOINT_GAP` outside the visible outline) is tried with the same bow
 * candidates as {@link routeArc}. Each tail's base bow is scored first; only
 * when no tail's base is clear does the dense bow sweep run. Any route with no
 * name-band/P/T/count-badge crossing beats every route with one; among equals the
 * least-covering route wins, and the first completely clear route returns at
 * once.
 */
export function routeAttackArrow(
  source: RectLike,
  to: Point,
  obstacles: readonly ArcObstacle[] = [],
  options: RouteArcOptions = {},
): AttackArrowRoute {
  const tails = attackTailCandidates(source, to, options.gap ?? ARROW_ENDPOINT_GAP);
  const active = activeObstacles(obstacles, options);
  if (tails.length === 0) {
    const from = { x: source.left + source.width / 2, y: source.top + source.height / 2 };
    return { d: `M ${from.x} ${from.y} L ${to.x} ${to.y}`, from };
  }
  const strokeWidth = options.strokeWidth ?? ARROW_QUIET_WIDTH;
  const clearance = clearanceFor(strokeWidth);
  const bounds = activeBounds(options.bounds, strokeWidth);
  const tipProjection = options.tipProjection ?? 0;
  const candidateScore: ObstacleScore = { band: 0, out: 0, nearBand: 0, cover: 0 };
  const bestScore: ObstacleScore = { band: 0, out: 0, nearBand: 0, cover: 0 };
  let hasBest = false;
  let bestFrom: Point | null = null;
  let bestControlX = 0;
  let bestControlY = 0;

  // Phase 1: each tail's base bow. An unobstructed arrow returns the aimed
  // tail's base arc with at most six candidates scored.
  for (const from of tails) {
    const dx = to.x - from.x;
    const dy = to.y - from.y;
    const dist = Math.sqrt(dx * dx + dy * dy);
    if (dist === 0) continue;
    const baseOffset = Math.min(80, dist * 0.3);
    const nx = -dy / dist;
    const ny = dx / dist;
    const controlX = from.x + dx * 0.5 + nx * baseOffset;
    const controlY = from.y + dy * 0.5 + ny * baseOffset;
    if (!quadraticObstacleScore(
      from, controlX, controlY, to, active, clearance, bounds, strokeWidth, tipProjection,
      candidateScore, hasBest ? bestScore : null,
    )) {
      continue;
    }
    if (!hasBest || isBetterScore(candidateScore, bestScore)) {
      hasBest = true;
      copyScore(bestScore, candidateScore);
      bestFrom = from;
      bestControlX = controlX;
      bestControlY = controlY;
    }
    if (isClearScore(candidateScore)) {
      return { d: pathFromControl(from, to, { x: controlX, y: controlY }), from };
    }
  }

  // Phase 2: no tail's base bow is clear, so sweep the dense bow set.
  let clearFrom: Point | null = null;
  let clearControlX = 0;
  let clearControlY = 0;
  for (const from of tails) {
    if (clearFrom !== null) break;
    const dx = to.x - from.x;
    const dy = to.y - from.y;
    const dist = Math.sqrt(dx * dx + dy * dy);
    if (dist === 0) continue;
    const baseOffset = Math.min(80, dist * 0.3);
    sweepControls(from, to, dist, baseOffset, (controlX, controlY) => {
      if (!quadraticObstacleScore(
        from, controlX, controlY, to, active, clearance, bounds, strokeWidth, tipProjection,
        candidateScore, hasBest ? bestScore : null,
      )) {
        return false;
      }
      if (!hasBest || isBetterScore(candidateScore, bestScore)) {
        hasBest = true;
        copyScore(bestScore, candidateScore);
        bestFrom = from;
        bestControlX = controlX;
        bestControlY = controlY;
      }
      if (isClearScore(candidateScore)) {
        clearFrom = from;
        clearControlX = controlX;
        clearControlY = controlY;
        return true;
      }
      return false;
    });
  }
  if (clearFrom !== null) {
    return { d: pathFromControl(clearFrom, to, { x: clearControlX, y: clearControlY }), from: clearFrom };
  }
  if (!hasBest || bestFrom === null) {
    return { d: `M ${tails[0].x} ${tails[0].y} L ${to.x} ${to.y}`, from: tails[0] };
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
