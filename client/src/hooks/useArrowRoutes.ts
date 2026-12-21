import { useEffect, useRef, useState } from "react";

import {
  blockArrowTailCandidates,
  isExcludedArcObstacle,
  routeArc,
  routeAttackArrow,
  routeBlockArrow,
  straightArrowPath,
  trimArrowToPoint,
  visibleOtherArrowHeads,
  type ArcObstacle,
  type ArrowHeadMark,
  type Point,
  type RectLike,
  type RotatedOutline,
} from "../components/targeting/arcPath.ts";
import { ARROW_ENDPOINT_GAP } from "../components/targeting/arrowVisuals.ts";
import {
  ARROW_ROUTE_GLIDE_MS,
  arcRouteEndForTip,
  easeOutCubic,
  parseArcRoutePath,
  parseArcRouteShape,
  projectArcRouteShape,
  trimArcRouteToTip,
  type ArcRouteShape,
} from "./arrowRouteGlide.ts";
import { useArrowMotionScale } from "./useArrowGrowth.ts";
import { cardsInMotion } from "./useLiveElementRects.ts";

/** One arrow to route this pass. `sourceRect` marks an arrow whose tail may
 *  leave the visible outline (an attack arrow's lower edges by default, or a
 *  block arrow's facing edges when `tailMode` is `"block"`); otherwise the
 *  route starts at `from`. */
export interface ArrowRouteRequest {
  key: string;
  sourceRect?: RectLike;
  /** Which outline tail candidates a `sourceRect` arrow may choose from.
   *  Defaults to the attack arrow's lower-edge candidates. */
  tailMode?: "attack" | "block";
  from: Point;
  to: Point;
  obstacles: readonly ArcObstacle[];
  excludeIds?: readonly (string | number)[];
  strokeWidth: number;
  /** Scaled attack-tail gap from the source outline. */
  endpointGap?: number;
  /** How far the marker's visible tip projects past the path end along its
   *  end tangent, in screen pixels. `to` is the visible tip when set; the
   *  routed path stops this far back along its actual end tangent. */
  tipProjection?: number;
  /** Visible rect the drawn curve and head must stay inside. */
  bounds?: RectLike;
  /** Least bend as a share of the chord (see `RouteArcOptions.minBend`). */
  minBend?: number;
}

export interface ArrowRouteRouter {
  routeArc: typeof routeArc;
  routeAttackArrow: typeof routeAttackArrow;
  routeBlockArrow: typeof routeBlockArrow;
}

const DEFAULT_ROUTER: ArrowRouteRouter = { routeArc, routeAttackArrow, routeBlockArrow };
const EMPTY_GROWING: ReadonlySet<string> = new Set();
const EMPTY_HEADS: readonly ArrowHeadMark[] = [];

interface CachedGeometry {
  source?: {
    left: number;
    top: number;
    width: number;
    height: number;
    outline?: RotatedOutline;
  };
  from: Point;
  to: Point;
  strokeWidth: number;
  bounds?: { left: number; top: number; width: number; height: number };
}

interface RouteGlide {
  from: RouteForm;
  to: RouteForm;
  targetD: string;
  startedAt: number;
  duration: number;
}

interface RouteCacheEntry {
  /** Last full-search route, for `routed` geometry and `routedInputKey`. */
  cachedD: string | null;
  cachedForm: RouteForm | null;
  routed: CachedGeometry | null;
  routedInputKey: string | null;
  lastInputKey: string | null;
  excludeKey: string;
  changedAt: number;
  /** True while the displayed route is a motion-frame approximation. */
  stale: boolean;
  /** The route currently visible for the arrow. */
  displayedD: string | null;
  /** Form (shape and tail anchor) backing `displayedD`. */
  displayedForm: RouteForm | null;
  /** Anchors `displayedD` was built from, to avoid rebuilding unchanged routes. */
  displayedAnchors: { from: Point; to: Point } | null;
  /** Active settled-route replacement; only the chord-local shape moves. */
  glide: RouteGlide | null;
  /** Chord-local shape held while the arrow grows; endpoints always follow. */
  hold: RouteForm | null;
}

/** A route's control shape plus where its tail attaches. The tail and end are
 *  re-read from the current request every render; only `shape` glides/holds. */
interface RouteForm {
  shape: ArcRouteShape;
  tail: RouteTail;
}

type RouteTail =
  | { kind: "from" }
  | { kind: "aimed" }
  | { kind: "outline"; x: number; y: number };

const ATTACK_TAIL_CANDIDATES: readonly RouteTail[] = [
  { kind: "aimed" },
  { kind: "outline", x: 0, y: 1 },
  { kind: "outline", x: -1, y: 0 },
  { kind: "outline", x: 1, y: 0 },
  { kind: "outline", x: -1, y: 1 },
  { kind: "outline", x: 1, y: 1 },
];

interface SourceOutlineFrame {
  centerX: number;
  centerY: number;
  halfWidth: number;
  halfHeight: number;
  cos: number;
  sin: number;
}

/** How far endpoints may move while cards are in motion before the cached
 *  route is replaced by the cheap base arc for that frame. */
const MOTION_REUSE_PX = 4;
/** Consecutive input changes within this window are treated as one motion. */
const MOTION_CHANGE_WINDOW_MS = 60;
/** Synchronous renders (React strict mode, a test's two back-to-back updates)
 *  are not per-frame motion; a real frame arrives at least this far apart. */
const MOTION_MIN_FRAME_MS = 4;
/** After the last movement, wait this long before running the full search. */
const SETTLE_DELAY_MS = 80;
/** Nominal duration of the first frame after the hook's frame loop goes idle. */
const NOMINAL_FRAME_MS = 16;
/** Ceiling on one frame-clock delta, so a stalled tab cannot skip a glide. */
const MAX_FRAME_DELTA_MS = 100;
/** Full route searches allowed in one render pass. Arrows over this budget
 *  draw the plain arc at once and are routed on later frames. */
export const MAX_FULL_ROUTES_PER_RENDER = 4;
/** Main-thread time every arrow overlay together may spend on full route
 *  searches in one frame. Once it is spent, the remaining arrows keep their
 *  cached or plain shape and are routed on later frames; the first search of
 *  a frame always runs, so routing still progresses when one search is slow. */
export const ROUTE_SEARCH_BUDGET_MS = 6;

/** Search time spent in the current frame, shared by the attack and block
 *  overlays so a crowded combat cannot stack both overlays' searches into one
 *  long task. A frame is told apart by the document timeline's time, which
 *  holds still for everything run in one animation frame; where there is no
 *  timeline the budget does not apply. */
const routeSearchBudget: { frame: number | null; spent: number; searches: number } = {
  frame: null,
  spent: 0,
  searches: 0,
};

function currentFrameTime(): number | null {
  if (typeof document === "undefined") return null;
  const time = document.timeline?.currentTime;
  return typeof time === "number" ? time : null;
}

function routeSearchAllowed(): boolean {
  const frame = currentFrameTime();
  if (frame === null) return true;
  if (frame !== routeSearchBudget.frame) {
    routeSearchBudget.frame = frame;
    routeSearchBudget.spent = 0;
    routeSearchBudget.searches = 0;
  }
  return routeSearchBudget.searches === 0 || routeSearchBudget.spent < ROUTE_SEARCH_BUDGET_MS;
}

function chargeRouteSearch(elapsed: number): void {
  routeSearchBudget.spent += elapsed;
  routeSearchBudget.searches += 1;
}

/** Starts a fresh search budget, for tests. */
export function resetRouteSearchBudget(): void {
  routeSearchBudget.frame = null;
  routeSearchBudget.spent = 0;
  routeSearchBudget.searches = 0;
}

interface HeadComparison {
  signature: string;
  headsByKey: Map<string, readonly ArrowHeadMark[]>;
  headKeys: Map<string, string>;
}

/** Every other arrow's visible tip is a protected head footprint for an arrow
 *  (minus heads converging on the same tip). The rounded positions of those
 *  heads are part of the arrow's cache key. The all-pairs comparison is only
 *  redone when some tip moved at all or an arrow came or went. */
function compareHeads(
  requests: readonly ArrowRouteRequest[],
  previous: HeadComparison | null,
): HeadComparison {
  let signature = "";
  for (const request of requests) {
    // Exact positions: whether two heads meet at one point is decided by exact
    // distance, so a sub-pixel move across that distance must redo the comparison.
    signature += `${request.key}@${request.to.x},${request.to.y},${request.strokeWidth};`;
  }
  if (previous !== null && previous.signature === signature) return previous;
  const allHeads: ArrowHeadMark[] = requests.map((request) => ({
    x: request.to.x,
    y: request.to.y,
    strokeWidth: request.strokeWidth,
  }));
  const headsByKey = new Map<string, readonly ArrowHeadMark[]>();
  const headKeys = new Map<string, string>();
  for (let index = 0; index < requests.length; index++) {
    const request = requests[index];
    const others: ArrowHeadMark[] = [];
    for (let otherIndex = 0; otherIndex < requests.length; otherIndex++) {
      if (otherIndex === index) continue;
      others.push(allHeads[otherIndex]);
    }
    const heads = visibleOtherArrowHeads(request.to, request.strokeWidth, others);
    headsByKey.set(request.key, heads.length > 0 ? heads : EMPTY_HEADS);
    headKeys.set(
      request.key,
      heads.map((head) => `${Math.round(head.x)},${Math.round(head.y)}`).join(";"),
    );
  }
  return { signature, headsByKey, headKeys };
}

interface FrameClock {
  time: number;
  lastTimestamp: number | null;
}

const obstacleSignatures = new WeakMap<readonly ArcObstacle[], string>();

function obstacleSignature(obstacles: readonly ArcObstacle[]): string {
  const cached = obstacleSignatures.get(obstacles);
  if (cached !== undefined) return cached;
  let signature = "";
  for (const obstacle of obstacles) {
    signature += `${Math.round(obstacle.left)},${Math.round(obstacle.top)},${Math.round(obstacle.width)},${Math.round(obstacle.height)}`;
    if (obstacle.outline) {
      signature += `~${Math.round(obstacle.outline.width)},${Math.round(obstacle.outline.height)},${Math.round(obstacle.outline.angleDeg)}`;
    }
    if (obstacle.kind === "count-badge") signature += "c";
    signature += `#${obstacle.id ?? ""}:${obstacle.ids?.join(",") ?? ""};`;
  }
  obstacleSignatures.set(obstacles, signature);
  return signature;
}

function geometryKey(request: ArrowRouteRequest): string {
  const start = request.sourceRect
    ? `s${Math.round(request.sourceRect.left)},${Math.round(request.sourceRect.top)},${Math.round(request.sourceRect.width)},${Math.round(request.sourceRect.height)}`
      + (request.sourceRect.outline
        ? `~${Math.round(request.sourceRect.outline.width)},${Math.round(request.sourceRect.outline.height)},${Math.round(request.sourceRect.outline.angleDeg)}`
        : "")
    : `p${Math.round(request.from.x)},${Math.round(request.from.y)}`;
  const bounds = request.bounds
    ? `b${Math.round(request.bounds.left)},${Math.round(request.bounds.top)},${Math.round(request.bounds.width)},${Math.round(request.bounds.height)}`
    : "";
  const mode = request.tailMode === "block" ? "k" : "";
  return `${mode}${start}>${Math.round(request.to.x)},${Math.round(request.to.y)}@${Math.round(request.strokeWidth)}|${bounds}`;
}

function captureGeometry(request: ArrowRouteRequest): CachedGeometry {
  const source = request.sourceRect
    ? {
      left: request.sourceRect.left,
      top: request.sourceRect.top,
      width: request.sourceRect.width,
      height: request.sourceRect.height,
      ...(request.sourceRect.outline ? { outline: { ...request.sourceRect.outline } } : {}),
    }
    : undefined;
  const bounds = request.bounds
    ? {
      left: request.bounds.left,
      top: request.bounds.top,
      width: request.bounds.width,
      height: request.bounds.height,
    }
    : undefined;
  return {
    ...(source ? { source } : {}),
    ...(bounds ? { bounds } : {}),
    from: { x: request.from.x, y: request.from.y },
    to: { x: request.to.x, y: request.to.y },
    strokeWidth: request.strokeWidth,
  };
}

function movedLessThanCached(previous: CachedGeometry, request: ArrowRouteRequest): boolean {
  if (Math.abs(previous.strokeWidth - request.strokeWidth) > 0.5) return false;
  const beforeBounds = previous.bounds;
  const afterBounds = request.bounds;
  if (beforeBounds || afterBounds) {
    if (!beforeBounds || !afterBounds) return false;
    if (
      Math.abs(beforeBounds.left - afterBounds.left) > 0.5
      || Math.abs(beforeBounds.top - afterBounds.top) > 0.5
      || Math.abs(beforeBounds.width - afterBounds.width) > 0.5
      || Math.abs(beforeBounds.height - afterBounds.height) > 0.5
    ) {
      return false;
    }
  }
  if (Math.abs(previous.to.x - request.to.x) > MOTION_REUSE_PX) return false;
  if (Math.abs(previous.to.y - request.to.y) > MOTION_REUSE_PX) return false;
  if (request.sourceRect) {
    const before = previous.source;
    if (!before) return false;
    if (Math.abs(before.left - request.sourceRect.left) > MOTION_REUSE_PX) return false;
    if (Math.abs(before.top - request.sourceRect.top) > MOTION_REUSE_PX) return false;
    if (Math.abs(before.width - request.sourceRect.width) > MOTION_REUSE_PX) return false;
    if (Math.abs(before.height - request.sourceRect.height) > MOTION_REUSE_PX) return false;
    const beforeOutline = before.outline;
    const afterOutline = request.sourceRect.outline;
    if (beforeOutline || afterOutline) {
      if (!beforeOutline || !afterOutline) return false;
      if (Math.abs(beforeOutline.width - afterOutline.width) > MOTION_REUSE_PX) return false;
      if (Math.abs(beforeOutline.height - afterOutline.height) > MOTION_REUSE_PX) return false;
      if (Math.abs(beforeOutline.angleDeg - afterOutline.angleDeg) > 4) return false;
    }
    return true;
  }
  if (previous.source) return false;
  return Math.abs(previous.from.x - request.from.x) <= MOTION_REUSE_PX
    && Math.abs(previous.from.y - request.from.y) <= MOTION_REUSE_PX;
}

function routeFull(
  request: ArrowRouteRequest,
  router: ArrowRouteRouter,
  otherHeads: readonly ArrowHeadMark[],
): string {
  const d = request.sourceRect
    ? request.tailMode === "block"
      ? router.routeBlockArrow(request.sourceRect, request.from, request.to, request.obstacles, {
        excludeIds: request.excludeIds,
        strokeWidth: request.strokeWidth,
        gap: request.endpointGap,
        bounds: request.bounds,
        tipProjection: request.tipProjection,
        otherHeads,
        minBend: request.minBend,
      }).d
      : router.routeAttackArrow(request.sourceRect, request.to, request.obstacles, {
        excludeIds: request.excludeIds,
        strokeWidth: request.strokeWidth,
        gap: request.endpointGap,
        bounds: request.bounds,
        tipProjection: request.tipProjection,
        otherHeads,
      }).d
    : router.routeArc(request.from, request.to, request.obstacles, {
      excludeIds: request.excludeIds,
      strokeWidth: request.strokeWidth,
      bounds: request.bounds,
      tipProjection: request.tipProjection,
      otherHeads,
      minBend: request.minBend,
    });
  return trimArcRouteToTip(d, request.to, request.tipProjection ?? 0);
}

/** The route currently visible for an entry: the glide's chord-local shape
 *  interpolation built from the CURRENT request anchors, otherwise the last
 *  committed form built from them. Completes a finished glide. */
function currentRoute(
  entry: RouteCacheEntry,
  request: ArrowRouteRequest,
  now: number,
): string | null {
  const glide = entry.glide;
  if (!glide) {
    if (entry.displayedForm === null) return entry.displayedD;
    return setDisplayed(entry, request, entry.displayedForm);
  }
  const raw = (now - glide.startedAt) / glide.duration;
  if (raw >= 1) {
    entry.glide = null;
    return setDisplayed(entry, request, glide.to, glide.targetD);
  }
  const form = glideFormAt(glide, request, easeOutCubic(Math.max(0, raw)));
  return setDisplayed(entry, request, form);
}

function sourceOutlineFrame(source: RectLike): SourceOutlineFrame {
  const outline = source.outline;
  const halfWidth = (outline ? outline.width : source.width) / 2;
  const halfHeight = (outline ? outline.height : source.height) / 2;
  const radians = outline ? (outline.angleDeg * Math.PI) / 180 : 0;
  return {
    centerX: source.left + source.width / 2,
    centerY: source.top + source.height / 2,
    halfWidth,
    halfHeight,
    cos: Math.cos(radians),
    sin: Math.sin(radians),
  };
}

function onSourceOutline(frame: SourceOutlineFrame, localX: number, localY: number): Point {
  return {
    x: frame.centerX + localX * frame.cos - localY * frame.sin,
    y: frame.centerY + localX * frame.sin + localY * frame.cos,
  };
}

function tailPoint(tail: RouteTail, request: ArrowRouteRequest): Point {
  const source = request.sourceRect;
  if (tail.kind === "from" || !source) return request.from;
  const gap = request.endpointGap ?? ARROW_ENDPOINT_GAP;
  if (tail.kind === "aimed") return trimArrowToPoint(source, request.to, gap).from;
  const frame = sourceOutlineFrame(source);
  return onSourceOutline(
    frame,
    tail.x * (frame.halfWidth + gap),
    tail.y * (frame.halfHeight + gap),
  );
}

function classifyAttackTail(request: ArrowRouteRequest, point: Point): RouteTail {
  if (!request.sourceRect) return { kind: "from" };
  let best: RouteTail = { kind: "from" };
  let bestDistance = Number.POSITIVE_INFINITY;
  for (const tail of ATTACK_TAIL_CANDIDATES) {
    const candidate = tailPoint(tail, request);
    const distance = Math.hypot(candidate.x - point.x, candidate.y - point.y);
    if (!Number.isFinite(distance) || distance >= bestDistance) continue;
    bestDistance = distance;
    best = tail;
  }
  return best;
}

/** Which block tail candidate a routed path left from, expressed as a tail the
 *  route cache can rebuild when the source rect moves. */
function classifyBlockTail(request: ArrowRouteRequest, point: Point): RouteTail {
  const source = request.sourceRect;
  if (!source) return { kind: "from" };
  const gap = request.endpointGap ?? ARROW_ENDPOINT_GAP;
  const candidates = blockArrowTailCandidates(source, request.from, request.to, gap);
  const frame = sourceOutlineFrame(source);
  let best: RouteTail = { kind: "from" };
  let bestDistance = Number.POSITIVE_INFINITY;
  for (let index = 0; index < candidates.length; index++) {
    const candidate = candidates[index];
    const distance = Math.hypot(candidate.x - point.x, candidate.y - point.y);
    if (!Number.isFinite(distance) || distance >= bestDistance) continue;
    bestDistance = distance;
    if (index === 0 || samePoint(candidate, request.from)) {
      best = { kind: "from" };
      continue;
    }
    const dx = candidate.x - frame.centerX;
    const dy = candidate.y - frame.centerY;
    const localX = dx * frame.cos + dy * frame.sin;
    const localY = -dx * frame.sin + dy * frame.cos;
    best = {
      kind: "outline",
      x: localX / (frame.halfWidth + gap),
      y: localY / (frame.halfHeight + gap),
    };
  }
  return best;
}

function formFromPath(
  d: string,
  request: ArrowRouteRequest,
  tailOverride?: RouteTail,
): RouteForm | null {
  const shape = parseArcRouteShape(d);
  if (!shape) return null;
  if (tailOverride) return { shape, tail: tailOverride };
  if (!request.sourceRect) return { shape, tail: { kind: "from" } };
  const parsed = parseArcRoutePath(d);
  if (!parsed) return null;
  return {
    shape,
    tail: request.tailMode === "block"
      ? classifyBlockTail(request, parsed.from)
      : classifyAttackTail(request, parsed.from),
  };
}

function samePoint(a: Point, b: Point): boolean {
  return Math.abs(a.x - b.x) < 1e-6 && Math.abs(a.y - b.y) < 1e-6;
}

function sameTail(a: RouteTail, b: RouteTail): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === "outline" && b.kind === "outline") {
    return Math.abs(a.x - b.x) < 1e-9 && Math.abs(a.y - b.y) < 1e-9;
  }
  return true;
}

function sameForm(a: RouteForm | null, b: RouteForm): boolean {
  return a !== null
    && a.shape.along === b.shape.along
    && a.shape.offset === b.shape.offset
    && sameTail(a.tail, b.tail);
}

/** Set the displayed route from `form`, rebuilding its tail and end from the
 *  current request anchors. `exactD` is reused verbatim only when its own
 *  endpoints already equal those anchors. */
function setDisplayed(
  entry: RouteCacheEntry,
  request: ArrowRouteRequest,
  form: RouteForm | null,
  exactD?: string,
): string {
  if (form === null) {
    const d = exactD ?? entry.displayedD ?? "";
    entry.displayedD = d;
    entry.displayedForm = null;
    entry.displayedAnchors = null;
    return d;
  }
  const from = tailPoint(form.tail, request);
  const tipProjection = request.tipProjection ?? 0;
  const to = tipProjection > 0
    ? arcRouteEndForTip(form.shape, from, request.to, tipProjection)
    : request.to;
  const anchors = { from, to };
  if (exactD !== undefined) {
    const parsed = parseArcRoutePath(exactD);
    if (parsed && samePoint(parsed.from, from) && samePoint(parsed.to, to)) {
      entry.displayedD = exactD;
      entry.displayedForm = form;
      entry.displayedAnchors = anchors;
      return exactD;
    }
  }
  if (
    entry.displayedD !== null
    && sameForm(entry.displayedForm, form)
    && entry.displayedAnchors !== null
    && samePoint(entry.displayedAnchors.from, from)
    && samePoint(entry.displayedAnchors.to, to)
  ) {
    return entry.displayedD;
  }
  const d = projectArcRouteShape(form.shape, from, to);
  entry.displayedD = d;
  entry.displayedForm = form;
  entry.displayedAnchors = anchors;
  return d;
}

function outlinePerimeter(x: number, y: number): number {
  if (y >= 1 - 1e-9) return (x + 1) / 2;
  if (x >= 1 - 1e-9) return 1 + (1 - y) / 2;
  if (y <= -1 + 1e-9) return 2 + (1 - x) / 2;
  return 3 + (y + 1) / 2;
}

function perimeterTail(perimeter: number): RouteTail {
  let s = perimeter % 4;
  if (s < 0) s += 4;
  if (s < 1) return { kind: "outline", x: -1 + 2 * s, y: 1 };
  if (s < 2) return { kind: "outline", x: 1, y: 1 - 2 * (s - 1) };
  if (s < 3) return { kind: "outline", x: 1 - 2 * (s - 2), y: -1 };
  return { kind: "outline", x: -1, y: -1 + 2 * (s - 3) };
}

function pointPerimeter(point: Point, request: ArrowRouteRequest): number {
  const source = request.sourceRect;
  if (!source) return 0;
  const gap = request.endpointGap ?? ARROW_ENDPOINT_GAP;
  const frame = sourceOutlineFrame(source);
  const dx = point.x - frame.centerX;
  const dy = point.y - frame.centerY;
  const localX = (dx * frame.cos + dy * frame.sin) / (frame.halfWidth + gap);
  const localY = (-dx * frame.sin + dy * frame.cos) / (frame.halfHeight + gap);
  const scale = Math.max(Math.abs(localX), Math.abs(localY)) || 1;
  return outlinePerimeter(localX / scale, localY / scale);
}

function tailPerimeter(tail: RouteTail, request: ArrowRouteRequest): number {
  if (tail.kind === "outline") return outlinePerimeter(tail.x, tail.y);
  return pointPerimeter(tailPoint(tail, request), request);
}

/** Length of the perimeter arc from `from` by `delta` (unwrapped) whose
 *  position modulo 4 lies in `[start, end]`. */
function perimeterSpanLength(
  from: number,
  delta: number,
  start: number,
  end: number,
): number {
  if (delta === 0) return 0;
  const tip = from + delta;
  const low = Math.min(from, tip);
  const high = Math.max(from, tip);
  const cuts = [low, high];
  const firstPeriod = Math.floor((low - end) / 4) - 1;
  const lastPeriod = Math.ceil((high - start) / 4) + 1;
  for (let period = firstPeriod; period <= lastPeriod; period++) {
    const startCut = period * 4 + start;
    if (startCut > low && startCut < high) cuts.push(startCut);
    const endCut = period * 4 + end;
    if (endCut > low && endCut < high) cuts.push(endCut);
  }
  cuts.sort((a, b) => a - b);
  let length = 0;
  for (let index = 0; index + 1 < cuts.length; index++) {
    const a = cuts[index];
    const b = cuts[index + 1];
    if (b - a <= 1e-9) continue;
    const folded = (((a + b) / 2) % 4 + 4) % 4;
    if (folded >= start && folded <= end) length += b - a;
  }
  return length;
}

/** Direction around the source perimeter from `from` to `to`. Perimeter
 *  s ∈ [0, 4) runs bottom-left (0) → bottom-right (1) → top-right (2) →
 *  top-left (3). Every attack tail leaves the lower outline, so the glide
 *  must stay in the lower half (s ∈ [0, 1.5] ∪ [3.5, 4]) where possible;
 *  equal or nearly equal routes prefer the one crossing the bottom edge
 *  (s ∈ [0, 1]) over the top edge. */
function glidePerimeterDelta(from: number, to: number): number {
  const forward = (((to - from) % 4) + 4) % 4;
  if (forward === 0) return 0;
  const backward = forward - 4;
  const upperForward = perimeterSpanLength(from, forward, 1.5, 3.5);
  const upperBackward = perimeterSpanLength(from, backward, 1.5, 3.5);
  if (Math.abs(upperForward - upperBackward) > 1e-9) {
    return upperForward < upperBackward ? forward : backward;
  }
  const bottomForward = perimeterSpanLength(from, forward, 0, 1);
  const bottomBackward = perimeterSpanLength(from, backward, 0, 1);
  if (Math.abs(bottomForward - bottomBackward) > 1e-9) {
    return bottomForward > bottomBackward ? forward : backward;
  }
  return backward;
}

function glideFormAt(
  glide: RouteGlide,
  request: ArrowRouteRequest,
  progress: number,
): RouteForm {
  if (progress <= 0) return glide.from;
  if (progress >= 1) return glide.to;
  const fromShape = glide.from.shape;
  const toShape = glide.to.shape;
  const shape: ArcRouteShape = {
    along: fromShape.along + (toShape.along - fromShape.along) * progress,
    offset: fromShape.offset + (toShape.offset - fromShape.offset) * progress,
  };
  if (!request.sourceRect || sameTail(glide.from.tail, glide.to.tail)) {
    return { shape, tail: glide.from.tail };
  }
  const fromPerimeter = tailPerimeter(glide.from.tail, request);
  const toPerimeter = tailPerimeter(glide.to.tail, request);
  const delta = glidePerimeterDelta(fromPerimeter, toPerimeter);
  return {
    shape,
    tail: perimeterTail(fromPerimeter + delta * progress),
  };
}

/** Hold the growing arrow's shape while its tail and end keep coming from the
 *  current request anchors. A hold that starts mid-glide first settles on the
 *  visible shape. */
function heldRoute(
  entry: RouteCacheEntry,
  request: ArrowRouteRequest,
  fallbackD: string,
  now: number,
): string {
  if (entry.hold === null) {
    const visible = currentRoute(entry, request, now) ?? entry.displayedD ?? fallbackD;
    entry.glide = null;
    entry.hold = entry.displayedForm ?? formFromPath(visible, request);
    return setDisplayed(entry, request, entry.hold, visible);
  }
  entry.glide = null;
  return setDisplayed(entry, request, entry.hold);
}

/** Present `targetD` as the entry's route: immediately for a new arrow or
 *  reduced motion, via a glide of the chord-local shape when it replaces a
 *  different settled route, and as a held shape while the arrow grows. Every
 *  route's tail and end always come from the current request anchors. */
function presentRoute(
  entry: RouteCacheEntry,
  request: ArrowRouteRequest,
  targetD: string,
  now: number,
  growing: boolean,
  reduceMotion: boolean,
  glideDuration: number,
): string {
  if (entry.displayedD === null) {
    entry.glide = null;
    return setDisplayed(entry, request, formFromPath(targetD, request), targetD);
  }
  if (reduceMotion) {
    entry.glide = null;
    return setDisplayed(entry, request, formFromPath(targetD, request), targetD);
  }
  if (growing) return heldRoute(entry, request, targetD, now);
  if (entry.glide === null && entry.displayedD === targetD) {
    return setDisplayed(entry, request, entry.displayedForm, targetD);
  }
  if (entry.glide !== null && entry.glide.targetD === targetD) {
    return currentRoute(entry, request, now) ?? targetD;
  }
  const fromPath = currentRoute(entry, request, now) ?? targetD;
  const fromForm = entry.displayedForm;
  const targetForm = formFromPath(targetD, request);
  if (fromForm === null || targetForm === null || sameForm(fromForm, targetForm)) {
    entry.glide = null;
    return setDisplayed(entry, request, targetForm, targetD);
  }
  entry.glide = {
    from: fromForm,
    to: targetForm,
    targetD,
    startedAt: now,
    duration: glideDuration,
  };
  return fromPath;
}

/**
 * Routes a batch of arrows with four cost and motion controls:
 *
 * - one route per (sourceRect/from, to, strokeWidth) per pass, so the five
 *   arrows of a collapsed pile share a single search;
 * - a per-arrow-key cache of the last full route keyed by rounded inputs (box,
 *   endpoints, stroke width, obstacle rects and excluded ids), so re-renders
 *   and sub-pixel card movement do not re-search;
 * - new or changed arrows draw the plain arc at once over a small per-render
 *   search budget (at most {@link MAX_FULL_ROUTES_PER_RENDER} searches);
 *   the remaining arrows are routed on later frames (the pile dedupe still
 *   keeps a pile to one search);
 * - an existing arrow while cards are moving reuses its cached route if its
 *   endpoints moved less than a few pixels, otherwise draws the base arc; the
 *   full search runs once after movement settles, and a settled route
 *   replacing a different displayed route glides over about 180ms (reduced
 *   motion replaces at once). While the arrow is still growing its shape is
 *   held while the endpoints keep following the moving card, and the settled
 *   route glides once growth ends.
 */
export function useCachedArrowRoutes(
  requests: readonly ArrowRouteRequest[],
  growing: ReadonlySet<string> = EMPTY_GROWING,
  router: ArrowRouteRouter = DEFAULT_ROUTER,
): ReadonlyMap<string, string> {
  const motionScale = useArrowMotionScale();
  const reduceMotion = motionScale === 0;
  const glideDuration = ARROW_ROUTE_GLIDE_MS * motionScale;
  const cacheRef = useRef<Map<string, RouteCacheEntry>>(new Map());
  const frameClockRef = useRef<FrameClock>({ time: 0, lastTimestamp: null });
  const headComparisonRef = useRef<HeadComparison | null>(null);
  const [settleTick, setSettleTick] = useState(0);
  const [frameTick, setFrameTick] = useState(0);
  const cache = cacheRef.current;
  // Glides run on the frame clock; motion detection (consecutive input
  // changes) stays on wall time, because the frame clock only advances while a
  // glide is running.
  const now = frameClockRef.current.time;
  const wallNow = Date.now();
  const inMotion = cardsInMotion();
  const routes = new Map<string, string>();
  const passFull = new Map<string, { d: string; request: ArrowRouteRequest; excludeKey: string }>();
  const passBase = new Map<string, string>();
  const seen = new Set<string>();
  let stalePending = false;
  let routeQueuePending = false;
  let fullSearchCount = 0;

  const heads = compareHeads(requests, headComparisonRef.current);
  headComparisonRef.current = heads;
  const { headsByKey, headKeys } = heads;

  const baseWithinPass = (request: ArrowRouteRequest, geometry: string): string => {
    let base = passBase.get(geometry);
    if (base === undefined) {
      base = straightArrowPath(request.from, request.to);
      passBase.set(geometry, base);
    }
    return base;
  };

  const routedWithinBudget = (request: ArrowRouteRequest, geometry: string, excludeKey: string): string | null => {
    const cached = passFull.get(geometry);
    if (cached && cached.request.obstacles === request.obstacles) {
      if (cached.excludeKey === excludeKey) return cached.d;
      // Covered pile members share a route only when they exclude the same
      // surfaces, including the count badges those surfaces carry.
      const before = new Set(cached.request.excludeIds?.map(String));
      const after = new Set(request.excludeIds?.map(String));
      if (request.obstacles.every((obstacle) =>
        isExcludedArcObstacle(obstacle, before) === isExcludedArcObstacle(obstacle, after)
      )) return cached.d;
    }
    if (fullSearchCount >= MAX_FULL_ROUTES_PER_RENDER) return null;
    if (!routeSearchAllowed()) return null;
    const started = performance.now();
    fullSearchCount += 1;
    const d = routeFull(request, router, headsByKey.get(request.key) ?? EMPTY_HEADS);
    chargeRouteSearch(performance.now() - started);
    passFull.set(geometry, { d, request, excludeKey });
    return d;
  };

  for (const request of requests) {
    seen.add(request.key);
    const geometry = geometryKey(request);
    const excludeKey = (request.excludeIds ?? []).map(String).join(",");
    const headKey = headKeys.get(request.key) ?? "";
    const inputKey = `${geometry}|${obstacleSignature(request.obstacles)}|${excludeKey}|h${headKey}`;
    let entry = cache.get(request.key);
    const previousChangeAt = entry?.changedAt ?? -Infinity;
    if (!entry) {
      entry = {
        cachedD: null,
        cachedForm: null,
        routed: null,
        routedInputKey: null,
        lastInputKey: null,
        excludeKey,
        changedAt: -Infinity,
        stale: false,
        displayedD: null,
        displayedForm: null,
        displayedAnchors: null,
        glide: null,
        hold: null,
      };
      cache.set(request.key, entry);
    }
    const inputChanged = entry.lastInputKey !== inputKey;
    if (inputChanged) {
      entry.lastInputKey = inputKey;
      entry.changedAt = wallNow;
    }
    const sincePreviousChange = wallNow - previousChangeAt;
    const recentlyChanged = Number.isFinite(previousChangeAt)
      && sincePreviousChange >= MOTION_MIN_FRAME_MS
      && sincePreviousChange < MOTION_CHANGE_WINDOW_MS;
    const moving = inMotion || (inputChanged && recentlyChanged);
    const isGrowing = growing.has(request.key);
    if (!isGrowing) entry.hold = null;

    // A new arrow has nothing to hold onto; it is routed within this pass's
    // search budget, or draws the plain arc now and is routed on a later
    // frame. Pile arrows can share a search when their exclusions agree.
    if (entry.cachedD === null) {
      const d = routedWithinBudget(request, geometry, excludeKey);
      if (d === null) {
        routeQueuePending = true;
        const base = baseWithinPass(request, geometry);
        const form = formFromPath(base, request, { kind: "from" });
        entry.stale = false;
        const displayed = setDisplayed(entry, request, form, base);
        entry.hold = isGrowing ? form : null;
        routes.set(request.key, displayed);
        continue;
      }
      const form = formFromPath(d, request);
      entry.cachedD = d;
      entry.cachedForm = form;
      entry.routed = captureGeometry(request);
      entry.routedInputKey = inputKey;
      entry.excludeKey = excludeKey;
      entry.stale = false;
      entry.glide = null;
      const displayed = setDisplayed(entry, request, form, d);
      entry.hold = isGrowing ? form : null;
      routes.set(request.key, displayed);
      continue;
    }

    const cachedMatches = entry.routedInputKey === inputKey;
    if (cachedMatches && !entry.stale) {
      routes.set(
        request.key,
        presentRoute(entry, request, entry.cachedD, now, isGrowing, reduceMotion, glideDuration),
      );
      continue;
    }
    if (cachedMatches && entry.stale && !moving) {
      entry.stale = false;
      routes.set(
        request.key,
        presentRoute(entry, request, entry.cachedD, now, isGrowing, reduceMotion, glideDuration),
      );
      continue;
    }

    if (moving) {
      const reusable = entry.routed !== null
        && entry.excludeKey === excludeKey
        && movedLessThanCached(entry.routed, request);
      entry.stale = true;
      stalePending = true;
      if (entry.glide !== null) {
        // A motion frame interrupts the glide at its visible shape, never
        // snapping back to the glide's start; endpoints stay on the current
        // anchors. Growth keeps holding that shape.
        const visible = currentRoute(entry, request, now);
        entry.glide = null;
        if (visible !== null) {
          if (isGrowing && entry.hold === null) entry.hold = entry.displayedForm;
          routes.set(request.key, visible);
          continue;
        }
      }
      if (isGrowing) {
        // Hold the route shape, but keep its endpoints on the moving card; the
        // settled route will glide once growth ends.
        routes.set(
          request.key,
          heldRoute(entry, request, entry.displayedD ?? entry.cachedD, now),
        );
        continue;
      }
      let frameD: string;
      if (reusable && entry.cachedForm !== null) {
        frameD = setDisplayed(entry, request, entry.cachedForm, entry.cachedD ?? undefined);
      } else {
        const base = baseWithinPass(request, geometry);
        frameD = setDisplayed(
          entry,
          request,
          formFromPath(base, request, { kind: "from" }),
          base,
        );
      }
      entry.glide = null;
      routes.set(request.key, frameD);
      continue;
    }

    const d = routedWithinBudget(request, geometry, excludeKey);
    if (d === null) {
      routeQueuePending = true;
      entry.stale = true;
      entry.glide = null;
      const base = baseWithinPass(request, geometry);
      const form = formFromPath(base, request, { kind: "from" });
      if (isGrowing) entry.hold = form;
      routes.set(request.key, setDisplayed(entry, request, form, base));
      continue;
    }
    entry.cachedD = d;
    entry.cachedForm = formFromPath(d, request);
    entry.routed = captureGeometry(request);
    entry.routedInputKey = inputKey;
    entry.excludeKey = excludeKey;
    entry.stale = false;
    routes.set(
      request.key,
      presentRoute(entry, request, d, now, isGrowing, reduceMotion, glideDuration),
    );
  }

  for (const key of cache.keys()) {
    if (!seen.has(key)) cache.delete(key);
  }

  let glidePending = false;
  for (const key of seen) {
    const entry = cache.get(key);
    if (entry?.glide && !growing.has(key)) {
      glidePending = true;
      break;
    }
  }

  useEffect(() => {
    if (!stalePending) return;
    const timer = window.setTimeout(() => setSettleTick((tick) => tick + 1), SETTLE_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [requests, settleTick, stalePending]);

  // Pending glides run on the frame clock rather than wall time, so a fake or
  // throttled frame loop still advances them deterministically. Going idle
  // forgets the last timestamp so the next wake counts as one nominal frame.
  useEffect(() => {
    if (!glidePending) frameClockRef.current.lastTimestamp = null;
    if (!glidePending && !routeQueuePending) return;
    const frame = window.requestAnimationFrame((timestamp) => {
      if (glidePending) {
        const clock = frameClockRef.current;
        if (clock.lastTimestamp === null) {
          clock.time += NOMINAL_FRAME_MS;
        } else {
          const delta = Math.min(MAX_FRAME_DELTA_MS, Math.max(0, timestamp - clock.lastTimestamp));
          clock.time += delta;
        }
        clock.lastTimestamp = timestamp;
      }
      setFrameTick((tick) => tick + 1);
    });
    return () => window.cancelAnimationFrame(frame);
  }, [requests, frameTick, glidePending, routeQueuePending, growing]);

  return routes;
}
