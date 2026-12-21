import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  arrowHeadFootprintSize,
  routeArc,
  routeAttackArrow,
  routeBlockArrow,
  straightArrowPath,
  trimArrowToPoint,
  type ArcObstacle,
  type Point,
  type RectLike,
} from "../../components/targeting/arcPath.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import {
  ARROW_ROUTE_GLIDE_MS,
  easeOutCubic,
  interpolateArcRoutePath,
  parseArcRoutePath,
  parseArcRouteShape,
  projectArcRouteShape,
} from "../arrowRouteGlide.ts";
import {
  MAX_FULL_ROUTES_PER_RENDER,
  ROUTE_SEARCH_BUDGET_MS,
  resetRouteSearchBudget,
  useCachedArrowRoutes,
  type ArrowRouteRequest,
  type ArrowRouteRouter,
} from "../useArrowRoutes.ts";

const motion = vi.hoisted(() => ({
  cardsInMotion: vi.fn<() => boolean>(() => false),
}));

vi.mock("../useLiveElementRects.ts", () => ({
  cardsInMotion: motion.cardsInMotion,
}));

const NO_GROWING: ReadonlySet<string> = new Set();
const FRAME_MS = 16;
const GLIDE_FRAMES = Math.ceil(ARROW_ROUTE_GLIDE_MS / FRAME_MS);
const HALF_GLIDE_FRAMES = Math.floor(GLIDE_FRAMES / 2);
const HALF_GLIDE_PROGRESS = (HALF_GLIDE_FRAMES * FRAME_MS) / ARROW_ROUTE_GLIDE_MS;

/** Signed perpendicular control offset from the route's chord, in px. */
function chordBow(d: string): number {
  const parsed = parseArcRoutePath(d)!;
  const dx = parsed.to.x - parsed.from.x;
  const dy = parsed.to.y - parsed.from.y;
  const length = Math.hypot(dx, dy);
  return ((parsed.control.x - parsed.from.x) * -dy
    + (parsed.control.y - parsed.from.y) * dx) / length;
}

/** Expected path at `progress`: the chord-local bow glides, while both
 *  endpoints always come from the current request anchors. */
function glidePath(
  fromD: string,
  toD: string,
  progress: number,
  request: ArrowRouteRequest,
): string {
  const from = parseArcRouteShape(fromD)!;
  const to = parseArcRouteShape(toD)!;
  return projectArcRouteShape(
    {
      along: from.along + (to.along - from.along) * progress,
      offset: from.offset + (to.offset - from.offset) * progress,
    },
    request.from,
    request.to,
  );
}

function arcRequest(
  key: string,
  from: Point = { x: 10, y: 20 },
  to: Point = { x: 110, y: 20 },
): ArrowRouteRequest {
  return { key, from, to, obstacles: [], excludeIds: [], strokeWidth: 6 };
}

function makeRouter(routeArcImpl: typeof routeArc = routeArc) {
  const routeArcSpy = vi.fn(routeArcImpl);
  const routeAttackArrowSpy = vi.fn(routeAttackArrow);
  const routeBlockArrowSpy = vi.fn(routeBlockArrow);
  return {
    routeArcSpy,
    routeAttackArrowSpy,
    routeBlockArrowSpy,
    router: {
      routeArc: routeArcSpy,
      routeAttackArrow: routeAttackArrowSpy,
      routeBlockArrow: routeBlockArrowSpy,
    } as unknown as ArrowRouteRouter,
  };
}

describe("interpolateArcRoutePath", () => {
  it("interpolates the tail, control and end points linearly", () => {
    const fromD = "M 0 0 Q 50 100 100 0";
    const toD = "M 20 10 Q 70 40 120 30";

    expect(parseArcRoutePath(interpolateArcRoutePath(fromD, toD, 0.5))).toEqual({
      from: { x: 10, y: 5 },
      control: { x: 60, y: 70 },
      to: { x: 110, y: 15 },
    });
    expect(interpolateArcRoutePath(fromD, toD, 0)).toBe(fromD);
    expect(interpolateArcRoutePath(fromD, toD, 1)).toBe(toD);
    expect(easeOutCubic(0.5)).toBeCloseTo(0.875, 6);
  });

  it("interpolates a straight M L path to a quadratic M Q path", () => {
    const straight = "M 10 20 L 110 20";
    const curved = "M 20 30 Q 70 0 120 40";
    const mid = interpolateArcRoutePath(straight, curved, 0.5);

    expect(mid).not.toContain(" L ");
    expect(mid).toContain(" Q ");
    const parsedMid = parseArcRoutePath(mid)!;
    expect(parsedMid.from).toEqual({ x: 15, y: 25 });
    expect(parsedMid.control).toEqual({ x: 65, y: 10 });
    expect(parsedMid.to).toEqual({ x: 115, y: 30 });
    expect(interpolateArcRoutePath(straight, curved, 1)).toBe(curved);
  });
});

describe("useCachedArrowRoutes", () => {
  let rafCallbacks: Map<number, FrameRequestCallback>;
  let nextRafId: number;
  let priorAnimationSpeed: number;
  let frameTimestamp: number;

  function flushAnimationFrame(stepMs = FRAME_MS) {
    frameTimestamp += stepMs;
    const pending = [...rafCallbacks.values()];
    rafCallbacks.clear();
    act(() => {
      for (const callback of pending) callback(frameTimestamp);
    });
  }

  function flushAnimationFrames(count: number, stepMs = FRAME_MS) {
    for (let index = 0; index < count; index++) flushAnimationFrame(stepMs);
  }

  beforeEach(() => {
    resetRouteSearchBudget();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    vi.setSystemTime(new Date(0));
    rafCallbacks = new Map();
    nextRafId = 1;
    frameTimestamp = 0;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      const id = nextRafId;
      nextRafId += 1;
      rafCallbacks.set(id, callback);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      rafCallbacks.delete(id);
    });
    motion.cardsInMotion.mockReset();
    motion.cardsInMotion.mockReturnValue(false);
    priorAnimationSpeed = usePreferencesStore.getState().animationSpeedMultiplier;
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
    motion.cardsInMotion.mockReset();
    usePreferencesStore.setState({ animationSpeedMultiplier: priorAnimationSpeed });
  });

  it("routes five pile arrows with the same rounded geometry in one full search", () => {
    const obstacles: readonly ArcObstacle[] = [];
    const requests: ArrowRouteRequest[] = ["a", "b", "c", "d", "e"].map((key, index) => ({
      key,
      sourceRect: { left: 100 + index * 0.1, top: 100, width: 60, height: 84 },
      from: { x: 130, y: 184 },
      to: { x: 400 + index * 0.1, y: 120 },
      obstacles,
      excludeIds: [100 + index],
      strokeWidth: 6 + index * 0.01,
      endpointGap: 6,
    }));
    const { routeArcSpy, routeAttackArrowSpy, router } = makeRouter();

    const { result } = renderHook(() =>
      useCachedArrowRoutes(requests, NO_GROWING, router));

    expect(routeAttackArrowSpy).toHaveBeenCalledTimes(1);
    expect(routeArcSpy).not.toHaveBeenCalled();
    const values = [...result.current.values()];
    expect(values).toHaveLength(5);
    const shapes = values.map((d) => parseArcRouteShape(d)!);
    const paths = values.map((d) => parseArcRoutePath(d)!);
    requests.forEach((request, index) => {
      const path = paths[index];
      expect(path.to).toEqual(request.to);
      const aimedTail = trimArrowToPoint(
        request.sourceRect!,
        request.to,
        request.endpointGap!,
      ).from;
      expect(path.from.x).toBeCloseTo(aimedTail.x, 6);
      expect(path.from.y).toBeCloseTo(aimedTail.y, 6);
    });
    for (const shape of shapes.slice(1)) {
      expect(shape.along).toBeCloseTo(shapes[0].along, 6);
      expect(shape.offset).toBeCloseTo(shapes[0].offset, 6);
    }
  });

  it("does not share a bend around a count badge with an arrow from that pile", () => {
    vi.spyOn(performance, "now").mockReturnValue(0);
    const from = { x: 0, y: 100 };
    const to = { x: 400, y: 100 };
    const obstacles: ArcObstacle[] = [
      { kind: "count-badge", id: "20", ids: ["20", "21"], left: 185, top: 90, width: 32, height: 19 },
    ];
    const requests = [
      { ...arcRequest("unrelated", from, to), obstacles, excludeIds: ["30"], strokeWidth: 4 },
      { ...arcRequest("pile-member", from, to), obstacles, excludeIds: ["21"], strokeWidth: 4 },
    ];
    const { result } = renderHook(() => useCachedArrowRoutes(requests));
    const bare = straightArrowPath(from, to);
    expect(chordBow(result.current.get("unrelated")!)).not.toBe(0);
    expect(result.current.get("pile-member")).toBe(bare);
  });

  it("routes block arrows through routeBlockArrow with minBend and keys them by source rect", () => {
    const sourceRect = { left: 100, top: 300, width: 60, height: 84 };
    const request: ArrowRouteRequest = {
      key: "block",
      sourceRect,
      tailMode: "block",
      from: { x: 130, y: 294 },
      to: { x: 400, y: 200 },
      obstacles: [],
      excludeIds: [2],
      strokeWidth: 6,
      endpointGap: 6,
      minBend: 0.12,
    };
    const {
      routeArcSpy,
      routeAttackArrowSpy,
      routeBlockArrowSpy,
      router,
    } = makeRouter();
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [request] } },
    );

    expect(routeBlockArrowSpy).toHaveBeenCalledTimes(1);
    expect(routeAttackArrowSpy).not.toHaveBeenCalled();
    expect(routeArcSpy).not.toHaveBeenCalled();
    expect(routeBlockArrowSpy.mock.calls[0][4]).toMatchObject({
      minBend: 0.12,
      excludeIds: [2],
      gap: 6,
    });
    const first = result.current.get("block");

    rerender({
      requests: [{
        ...request,
        sourceRect: { ...sourceRect, left: 120 },
        from: { x: 150, y: 294 },
      }],
    });

    expect(routeBlockArrowSpy).toHaveBeenCalledTimes(2);
    expect(result.current.get("block")).not.toBe(first);
  });

  it("passes the visible bounds to both arrow routers", () => {
    const bounds = { left: 12, top: 34, width: 500, height: 300 };
    const arc: ArrowRouteRequest = { ...arcRequest("arc"), bounds };
    const attack: ArrowRouteRequest = {
      key: "attack",
      sourceRect: { left: 100, top: 100, width: 60, height: 84 },
      from: { x: 130, y: 184 },
      to: { x: 420, y: 150 },
      obstacles: [],
      excludeIds: [1],
      strokeWidth: 6,
      endpointGap: 6,
      bounds,
    };
    const { routeArcSpy, routeAttackArrowSpy, router } = makeRouter();

    renderHook(() => useCachedArrowRoutes([arc, attack], NO_GROWING, router));

    expect(routeArcSpy).toHaveBeenCalledTimes(1);
    expect(routeAttackArrowSpy).toHaveBeenCalledTimes(1);
    expect(routeArcSpy.mock.calls[0][3]).toMatchObject({ bounds });
    expect(routeAttackArrowSpy.mock.calls[0][3]).toMatchObject({ bounds });
  });

  it("places the visible tip on a viewer arrow's target, not the pulled-back path end", () => {
    const sourceRect = { left: 100, top: 100, width: 60, height: 84 };
    const tip = { x: 420, y: 700 };
    const tipProjection = 4.8;
    const request: ArrowRouteRequest = {
      key: "viewer",
      sourceRect,
      from: { x: 130, y: 184 },
      to: tip,
      tipProjection,
      obstacles: [],
      excludeIds: [],
      strokeWidth: 6,
      endpointGap: 6,
    };
    const { router } = makeRouter();
    const { result } = renderHook(() =>
      useCachedArrowRoutes([request], NO_GROWING, router));
    const d = result.current.get("viewer")!;
    const parsed = parseArcRoutePath(d)!;
    expect(parsed.to).not.toEqual(tip);
    const dx = parsed.to.x - parsed.control.x;
    const dy = parsed.to.y - parsed.control.y;
    const length = Math.hypot(dx, dy);
    const visible = {
      x: parsed.to.x + (dx / length) * tipProjection,
      y: parsed.to.y + (dy / length) * tipProjection,
    };
    expect(visible.x).toBeCloseTo(tip.x, 4);
    expect(visible.y).toBeCloseTo(tip.y, 4);
  });

  it("does not search again when the inputs are unchanged on a re-render", () => {
    const request = arcRequest("a");
    const { routeArcSpy, router } = makeRouter();
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [request] } },
    );
    expect(routeArcSpy).toHaveBeenCalledTimes(1);
    const first = result.current.get("a");

    rerender({
      requests: [{
        ...request,
        from: { ...request.from },
        to: { ...request.to },
        obstacles: [],
        excludeIds: [],
      }],
    });

    expect(routeArcSpy).toHaveBeenCalledTimes(1);
    expect(result.current.get("a")).toBe(first);
  });

  it("re-routes only the arrow whose inputs changed", () => {
    const a = arcRequest("a", { x: 10, y: 20 }, { x: 110, y: 20 });
    const b = arcRequest("b", { x: 10, y: 200 }, { x: 110, y: 200 });
    const { routeArcSpy, router } = makeRouter();
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [a, b] } },
    );
    expect(routeArcSpy).toHaveBeenCalledTimes(2);
    const beforeB = result.current.get("b");

    rerender({ requests: [{ ...a, from: { x: 12, y: 20 } }, b] });

    expect(routeArcSpy).toHaveBeenCalledTimes(3);
    expect(result.current.get("b")).toBe(beforeB);
    expect(result.current.get("a")).not.toBe(beforeB);
  });

  it("gives each arrow the other arrows' head footprints and keys them by rounded tips", () => {
    const a = arcRequest("a", { x: 10, y: 20 }, { x: 110, y: 20 });
    const b = arcRequest("b", { x: 10, y: 120 }, { x: 510, y: 120 });
    const { routeArcSpy, router } = makeRouter();
    const { rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [a, b] } },
    );
    expect(routeArcSpy).toHaveBeenCalledTimes(2);
    const optionsFor = (from: Point) => routeArcSpy.mock.calls.find(
      (call) => call[0].x === from.x && call[0].y === from.y,
    )?.[3];
    expect(optionsFor(a.from)?.otherHeads).toEqual([
      { x: b.to.x, y: b.to.y, strokeWidth: b.strokeWidth },
    ]);
    expect(optionsFor(b.from)?.otherHeads).toEqual([
      { x: a.to.x, y: a.to.y, strokeWidth: a.strokeWidth },
    ]);

    // Moving one arrow's tip changes the other arrow's head cache key too.
    const movedA = { ...a, to: { x: 120, y: 20 } };
    rerender({ requests: [movedA, b] });
    expect(routeArcSpy).toHaveBeenCalledTimes(4);
    const optionsForB = () => routeArcSpy.mock.calls
      .filter((call) => call[0].x === b.from.x && call[0].y === b.from.y)
      .at(-1)?.[3];
    expect(optionsForB()?.otherHeads).toEqual([
      { x: movedA.to.x, y: movedA.to.y, strokeWidth: movedA.strokeWidth },
    ]);
  });

  it("skips heads of arrows converging on the same tip and does not re-route them", () => {
    const a = arcRequest("a", { x: 10, y: 20 }, { x: 110, y: 20 });
    const b = arcRequest("b", { x: 10, y: 80 }, { x: 110, y: 20 });
    const { routeArcSpy, router } = makeRouter();
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [a, b] } },
    );
    expect(routeArcSpy).toHaveBeenCalledTimes(2);
    expect(routeArcSpy.mock.calls[0][3]?.otherHeads).toEqual([]);
    expect(routeArcSpy.mock.calls[1][3]?.otherHeads).toEqual([]);
    const beforeB = result.current.get("b");

    rerender({ requests: [{ ...a, from: { x: 12, y: 20 } }, b] });

    expect(routeArcSpy).toHaveBeenCalledTimes(3);
    expect(result.current.get("b")).toBe(beforeB);
  });

  it("reuses the cached bow within 4px during motion while routing a new arrow at once", () => {
    const existing = arcRequest("existing");
    const { routeArcSpy, router } = makeRouter();
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [existing] } },
    );
    const initialD = result.current.get("existing");
    expect(routeArcSpy).toHaveBeenCalledTimes(1);

    motion.cardsInMotion.mockReturnValue(true);
    const moved = { ...existing, from: { x: 12, y: 20 } };
    const fresh = arcRequest("fresh", { x: 300, y: 100 }, { x: 420, y: 100 });
    act(() => { vi.advanceTimersByTime(16); });
    rerender({ requests: [moved, fresh] });

    const reusedD = result.current.get("existing")!;
    const reused = parseArcRoutePath(reusedD)!;
    expect(routeArcSpy).toHaveBeenCalledTimes(2);
    expect(routeArcSpy.mock.calls[1][0]).toEqual(fresh.from);
    expect(reused.from).toEqual(moved.from);
    expect(reused.to).toEqual(moved.to);
    expect(chordBow(reusedD)).toBeCloseTo(chordBow(initialD!), 6);
    expect(result.current.get("fresh")).toBeDefined();
    expect(result.current.get("fresh")).not.toBe(initialD);
  });

  it("glides a settled route replacement from the displayed route to the new one", () => {
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const routeArcSpy = vi.fn(() => queuedRoutes.shift() ?? newRoute);
    const routeAttackArrowSpy = vi.fn(routeAttackArrow);
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: routeAttackArrowSpy,
    } as unknown as ArrowRouteRouter;
    const initial = arcRequest("a");
    const moved = arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 });
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [initial] } },
    );
    expect(result.current.get("a")).toBe(oldRoute);

    motion.cardsInMotion.mockReturnValue(true);
    rerender({ requests: [moved] });
    expect(routeArcSpy).toHaveBeenCalledTimes(1);
    const baseRoute = straightArrowPath(moved.from, moved.to);
    expect(result.current.get("a")).toBe(baseRoute);

    motion.cardsInMotion.mockReturnValue(false);
    act(() => { vi.advanceTimersByTime(80); });
    expect(routeArcSpy).toHaveBeenCalledTimes(2);
    expect(result.current.get("a")).toBe(baseRoute);
    expect(rafCallbacks.size).toBe(1);

    flushAnimationFrames(HALF_GLIDE_FRAMES);
    const mid = result.current.get("a")!;
    const parsedMid = parseArcRoutePath(mid)!;
    const parsedBase = parseArcRoutePath(baseRoute)!;
    const parsedNew = parseArcRoutePath(newRoute)!;
    expect(mid).not.toBe(baseRoute);
    expect(mid).not.toBe(newRoute);
    expect(parsedMid.from.x).toBeGreaterThanOrEqual(parsedNew.from.x);
    expect(parsedMid.from.x).toBeLessThanOrEqual(parsedBase.from.x);
    expect(parsedMid.control.y).toBeGreaterThan(parsedNew.control.y);
    expect(parsedMid.control.y).toBeLessThan(parsedBase.control.y);
    expect(parsedMid.to.x).toBeGreaterThanOrEqual(parsedNew.to.x);
    expect(parsedMid.to.x).toBeLessThanOrEqual(parsedBase.to.x);

    flushAnimationFrames(GLIDE_FRAMES - HALF_GLIDE_FRAMES);
    expect(result.current.get("a")).toBe(newRoute);
    expect(rafCallbacks.size).toBe(0);
  });

  it("keeps both ends on the current anchors while only the bow glides", () => {
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const routeArcSpy = vi.fn(() => queuedRoutes.shift() ?? newRoute);
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const initial = arcRequest("a");
    const moved = arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 });
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [initial] } },
    );
    expect(result.current.get("a")).toBe(oldRoute);

    act(() => { vi.advanceTimersByTime(100); });
    rerender({ requests: [moved] });
    const startD = result.current.get("a")!;
    expect(parseArcRoutePath(startD)!.from).toEqual(moved.from);
    expect(parseArcRoutePath(startD)!.to).toEqual(moved.to);
    expect(startD).toBe(glidePath(oldRoute, newRoute, 0, moved));

    flushAnimationFrames(HALF_GLIDE_FRAMES);
    const midD = result.current.get("a")!;
    const mid = parseArcRoutePath(midD)!;
    expect(mid.from).toEqual(moved.from);
    expect(mid.to).toEqual(moved.to);
    expect(midD).toBe(glidePath(oldRoute, newRoute, easeOutCubic(HALF_GLIDE_PROGRESS), moved));

    flushAnimationFrames(GLIDE_FRAMES - HALF_GLIDE_FRAMES);
    expect(result.current.get("a")).toBe(newRoute);
  });

  it("completes a glide on frame timestamps with no wall-clock time passing", () => {
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const routeArcSpy = vi.fn(() => queuedRoutes.shift() ?? newRoute);
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const initial = arcRequest("a");
    const moved = arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 });
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [initial] } },
    );
    expect(result.current.get("a")).toBe(oldRoute);

    rerender({ requests: [moved] });
    expect(result.current.get("a")).toBe(glidePath(oldRoute, newRoute, 0, moved));
    expect(routeArcSpy).toHaveBeenCalledTimes(2);
    expect(rafCallbacks.size).toBe(1);

    // Fake rAF timestamps move the glide clock; fake Date stays at epoch 0.
    const frames = Math.ceil(ARROW_ROUTE_GLIDE_MS / FRAME_MS) + 1;
    flushAnimationFrames(frames);

    expect(Date.now()).toBe(0);
    expect(rafCallbacks.size).toBe(0);
    expect(result.current.get("a")).toBe(newRoute);
  });

  it("glides between attack tails along the moving source's lower outline", () => {
    const baseRect = { left: 100, top: 100, width: 60, height: 84 };
    const gap = 6;
    const initialTo: Point = { x: 420, y: 150 };
    const glideTo: Point = { x: 440, y: 152 };

    const requestAt = (
      dx: number,
      dy: number,
      target: Point,
    ): ArrowRouteRequest => {
      const sourceRect = {
        ...baseRect,
        left: baseRect.left + dx,
        top: baseRect.top + dy,
      };
      return {
        key: "a",
        sourceRect,
        from: {
          x: sourceRect.left + sourceRect.width / 2,
          y: sourceRect.top + sourceRect.height / 2,
        },
        to: target,
        obstacles: [],
        excludeIds: [],
        strokeWidth: 6,
        endpointGap: gap,
      };
    };

    type TailResolver = (source: RectLike, target: Point) => Point;
    const aimed: TailResolver = (source, target) => trimArrowToPoint(source, target, gap).from;
    const onSourceOutline = (localX: number, localY: number): TailResolver =>
      (source) => ({
        x: source.left + source.width / 2 + localX * (source.width / 2 + gap),
        y: source.top + source.height / 2 + localY * (source.height / 2 + gap),
      });
    const bottomCentre = onSourceOutline(0, 1);
    const rightMid = onSourceOutline(1, 0);
    const leftMid = onSourceOutline(-1, 0);

    const routeFrom = (from: Point, target: Point, bow: number): string => {
      const dx = target.x - from.x;
      const dy = target.y - from.y;
      const length = Math.hypot(dx, dy);
      const nx = -dy / length;
      const ny = dx / length;
      const controlX = from.x + dx * 0.5 + nx * bow;
      const controlY = from.y + dy * 0.5 + ny * bow;
      return `M ${from.x} ${from.y} Q ${controlX} ${controlY} ${target.x} ${target.y}`;
    };

    const scenarios: readonly {
      oldTail: TailResolver;
      newTail: TailResolver;
    }[] = [
      { oldTail: aimed, newTail: bottomCentre },
      { oldTail: rightMid, newTail: leftMid },
    ];
    // Each frame moves the source less than half a pixel, so its rounded
    // geometry key stays fixed and the glide continues across frames.
    const frameOffsets = [
      { dx: 0.1, dy: 0.05 },
      { dx: 0.2, dy: 0.1 },
      { dx: 0.3, dy: 0.15 },
      { dx: 0.2, dy: 0.1 },
      { dx: 0.1, dy: 0.05 },
      { dx: 0, dy: 0 },
    ];

    for (const scenario of scenarios) {
      let attackCalls = 0;
      let newRoute = "";
      const routeAttackArrowSpy = vi.fn((source: RectLike, target: Point) => {
        const oldCall = attackCalls === 0;
        attackCalls += 1;
        const from = oldCall
          ? scenario.oldTail(source, target)
          : scenario.newTail(source, target);
        const d = routeFrom(from, target, oldCall ? -24 : 36);
        if (!oldCall) newRoute = d;
        return { d, from };
      });
      const routeArcSpy = vi.fn(routeArc);
      const router = {
        routeArc: routeArcSpy,
        routeAttackArrow: routeAttackArrowSpy,
      } as unknown as ArrowRouteRouter;

      const { result, rerender, unmount } = renderHook(
        ({ requests }: { requests: ArrowRouteRequest[] }) =>
          useCachedArrowRoutes(requests, NO_GROWING, router),
        { initialProps: { requests: [requestAt(0, 0, initialTo)] } },
      );
      expect(routeAttackArrowSpy).toHaveBeenCalledTimes(1);

      act(() => { vi.advanceTimersByTime(100); });
      rerender({ requests: [requestAt(0, 0, glideTo)] });
      expect(routeAttackArrowSpy).toHaveBeenCalledTimes(2);

      const assertLowerOutlineTail = (
        d: string,
        request: ArrowRouteRequest,
      ) => {
        const parsed = parseArcRoutePath(d)!;
        const source = request.sourceRect!;
        const cx = source.left + source.width / 2;
        const cy = source.top + source.height / 2;
        const onVerticalEdge = Math.abs(
          Math.abs(parsed.from.x - cx) - (source.width / 2 + gap),
        ) <= 0.5;
        const onHorizontalEdge = Math.abs(
          Math.abs(parsed.from.y - cy) - (source.height / 2 + gap),
        ) <= 0.5;
        expect(onVerticalEdge || onHorizontalEdge).toBe(true);
        expect(parsed.from.y).toBeGreaterThanOrEqual(cy - 1e-6);
        expect(parsed.to).toEqual(request.to);
      };

      assertLowerOutlineTail(result.current.get("a")!, requestAt(0, 0, glideTo));

      for (const [index, offset] of frameOffsets.entries()) {
        // Wall time drives motion detection; the frame below drives the glide.
        act(() => { vi.advanceTimersByTime(30); });
        const frameRequest = requestAt(offset.dx, offset.dy, glideTo);
        rerender({ requests: [frameRequest] });
        flushAnimationFrame(40);
        assertLowerOutlineTail(result.current.get("a")!, frameRequest);
        if (index === frameOffsets.length - 1) {
          expect(result.current.get("a")).toBe(newRoute);
        }
      }
      expect(rafCallbacks.size).toBe(0);
      unmount();
    }
  });

  it("keeps the held bow while a growing attack arrow's source rect moves", () => {
    const source = { left: 100, top: 100, width: 60, height: 84 };
    const to = { x: 400, y: 142 };
    const request = (left: number): ArrowRouteRequest => ({
      key: "a",
      sourceRect: { ...source, left },
      from: { x: left + 30, y: 142 },
      to,
      obstacles: [],
      excludeIds: [],
      strokeWidth: 6,
      endpointGap: 6,
    });
    const growing: ReadonlySet<string> = new Set(["a"]);
    const { router } = makeRouter();
    const { result, rerender } = renderHook(
      ({ requests, growingKeys }: {
        requests: ArrowRouteRequest[];
        growingKeys: ReadonlySet<string>;
      }) => useCachedArrowRoutes(requests, growingKeys, router),
      { initialProps: { requests: [request(100)], growingKeys: growing } },
    );
    const beforeD = result.current.get("a")!;
    const before = parseArcRoutePath(beforeD)!;
    const beforeBow = chordBow(beforeD);

    rerender({ requests: [request(140)], growingKeys: growing });
    const afterD = result.current.get("a")!;
    const after = parseArcRoutePath(afterD)!;

    expect(after.from.x - before.from.x).toBeCloseTo(40, 6);
    expect(after.from.y).toBeCloseTo(before.from.y, 6);
    expect(after.to.x).toBeCloseTo(before.to.x, 6);
    expect(after.to.y).toBeCloseTo(before.to.y, 6);
    expect(chordBow(afterD)).toBeCloseTo(beforeBow, 6);
  });

  it("interrupts a glide at its visible interpolation when growth starts, then glides to the new route", () => {
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const routeArcSpy = vi.fn(() => queuedRoutes.shift() ?? newRoute);
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const initial = arcRequest("a");
    const moved = arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 });
    const growing: ReadonlySet<string> = new Set(["a"]);
    const { result, rerender } = renderHook(
      ({ requests, growingKeys }: {
        requests: ArrowRouteRequest[];
        growingKeys: ReadonlySet<string>;
      }) => useCachedArrowRoutes(requests, growingKeys, router),
      { initialProps: { requests: [initial], growingKeys: NO_GROWING } },
    );
    expect(result.current.get("a")).toBe(oldRoute);

    act(() => { vi.advanceTimersByTime(100); });
    rerender({ requests: [moved], growingKeys: NO_GROWING });
    const started = parseArcRoutePath(result.current.get("a")!)!;
    expect(started.from).toEqual(moved.from);
    expect(started.to).toEqual(moved.to);
    expect(result.current.get("a")).toBe(glidePath(oldRoute, newRoute, 0, moved));

    flushAnimationFrames(HALF_GLIDE_FRAMES);
    const visible = glidePath(oldRoute, newRoute, easeOutCubic(HALF_GLIDE_PROGRESS), moved);
    const visibleParsed = parseArcRoutePath(visible)!;
    expect(visibleParsed.from).toEqual(moved.from);
    expect(visibleParsed.to).toEqual(moved.to);
    expect(result.current.get("a")).toBe(visible);

    rerender({ requests: [moved], growingKeys: growing });
    expect(result.current.get("a")).toBe(visible);
    expect(result.current.get("a")).not.toBe(oldRoute);

    rerender({ requests: [moved], growingKeys: NO_GROWING });
    flushAnimationFrames(GLIDE_FRAMES);
    expect(result.current.get("a")).toBe(newRoute);
  });

  it("interrupts a glide on a motion frame without snapping to its start", () => {
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const routeArcSpy = vi.fn(() => queuedRoutes.shift() ?? newRoute);
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const initial = arcRequest("a");
    const moved = arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 });
    const nudged = arcRequest("a", { x: 14, y: 30 }, { x: 110, y: 30 });
    const growing: ReadonlySet<string> = new Set(["a"]);
    const { result, rerender } = renderHook(
      ({ requests, growingKeys }: {
        requests: ArrowRouteRequest[];
        growingKeys: ReadonlySet<string>;
      }) => useCachedArrowRoutes(requests, growingKeys, router),
      { initialProps: { requests: [initial], growingKeys: NO_GROWING } },
    );

    act(() => { vi.advanceTimersByTime(100); });
    rerender({ requests: [moved], growingKeys: NO_GROWING });
    flushAnimationFrames(HALF_GLIDE_FRAMES);
    expect(result.current.get("a")).toBe(
      glidePath(oldRoute, newRoute, easeOutCubic(HALF_GLIDE_PROGRESS), moved),
    );

    motion.cardsInMotion.mockReturnValue(true);
    rerender({ requests: [nudged], growingKeys: growing });
    const visible = glidePath(oldRoute, newRoute, easeOutCubic(HALF_GLIDE_PROGRESS), nudged);
    const parsedVisible = parseArcRoutePath(visible)!;
    expect(parsedVisible.from).toEqual(nudged.from);
    expect(parsedVisible.to).toEqual(nudged.to);
    expect(result.current.get("a")).toBe(visible);
    expect(result.current.get("a")).not.toBe(oldRoute);
  });

  it("replaces the route immediately under reduced motion", () => {
    act(() => { usePreferencesStore.setState({ animationSpeedMultiplier: 0 }); });
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const routeArcSpy = vi.fn(() => queuedRoutes.shift() ?? newRoute);
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [arcRequest("a")] } },
    );
    expect(result.current.get("a")).toBe(oldRoute);

    act(() => { vi.advanceTimersByTime(100); });
    rerender({ requests: [arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 })] });

    expect(routeArcSpy).toHaveBeenCalledTimes(2);
    expect(result.current.get("a")).toBe(newRoute);
    expect(rafCallbacks.size).toBe(0);
  });

  it("holds the route shape while the arrow grows, following moved endpoints, then glides", () => {
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const routeArcSpy = vi.fn(() => queuedRoutes.shift() ?? newRoute);
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const growing: ReadonlySet<string> = new Set(["a"]);
    const initial = arcRequest("a");
    const moved = arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 });
    const { result, rerender } = renderHook(
      ({ requests, growingKeys }: {
        requests: ArrowRouteRequest[];
        growingKeys: ReadonlySet<string>;
      }) => useCachedArrowRoutes(requests, growingKeys, router),
      { initialProps: { requests: [initial], growingKeys: growing } },
    );
    expect(result.current.get("a")).toBe(oldRoute);

    act(() => { vi.advanceTimersByTime(100); });
    rerender({ requests: [moved], growingKeys: growing });
    expect(routeArcSpy).toHaveBeenCalledTimes(2);
    expect(result.current.get("a")).toBe("M 10 30 Q 60 90 110 30");

    rerender({ requests: [moved], growingKeys: NO_GROWING });
    expect(result.current.get("a")).toBe("M 10 30 Q 60 90 110 30");
    expect(rafCallbacks.size).toBe(1);

    flushAnimationFrames(HALF_GLIDE_FRAMES);
    const mid = parseArcRoutePath(result.current.get("a")!)!;
    expect(mid.control.y).toBeGreaterThan(0);
    expect(mid.control.y).toBeLessThan(60);

    flushAnimationFrames(GLIDE_FRAMES - HALF_GLIDE_FRAMES);
    expect(result.current.get("a")).toBe(newRoute);
  });

  it("redoes the head comparison when two tips cross the meeting distance within one rounded pixel", () => {
    const reach = arrowHeadFootprintSize(4);
    const nearX = 100 + reach - 0.24;
    const farX = 100 + reach + 0.24;
    expect(Math.round(nearX)).toBe(Math.round(farX));
    // The route records how many other heads it was asked to avoid.
    const routeArcSpy = vi.fn((from: Point, to: Point, _obstacles: unknown, options?: { otherHeads?: readonly unknown[] }) => (
      `M ${from.x} ${from.y} Q ${(from.x + to.x) / 2} ${(from.y + to.y) / 2 - 10 * (1 + (options?.otherHeads?.length ?? 0))} ${to.x} ${to.y}`
    ));
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const requestsAt = (tipX: number): ArrowRouteRequest[] => [
      { key: "a", from: { x: 100, y: 400 }, to: { x: 100, y: 200 }, obstacles: [], excludeIds: [], strokeWidth: 4 },
      { key: "b", from: { x: 300, y: 400 }, to: { x: tipX, y: 200 }, obstacles: [], excludeIds: [], strokeWidth: 4 },
    ];
    let requests = requestsAt(nearX);
    const warm = renderHook(() => useCachedArrowRoutes(requests, NO_GROWING, router));
    act(() => { vi.advanceTimersByTime(200); });
    flushAnimationFrames(4);
    requests = requestsAt(farX);
    warm.rerender();
    for (let pass = 0; pass < 4; pass++) {
      act(() => { vi.advanceTimersByTime(200); });
      flushAnimationFrames(4);
      warm.rerender();
    }
    const warmRoute = warm.result.current.get("b");

    resetRouteSearchBudget();
    const cold = renderHook(() => useCachedArrowRoutes(requestsAt(farX), NO_GROWING, router));
    act(() => { vi.advanceTimersByTime(200); });
    flushAnimationFrames(4);

    expect(warmRoute).toBe(cold.result.current.get("b"));
  });

  it("shares one search time budget per frame across overlays and routes the rest on later frames", () => {
    let clock = 0;
    vi.spyOn(performance, "now").mockImplementation(() => clock);
    // One animation frame is one document-timeline time; each flushed frame
    // moves it on.
    let frameTime = 1000;
    const timeline = Object.getOwnPropertyDescriptor(document, "timeline");
    Object.defineProperty(document, "timeline", {
      configurable: true,
      get: () => ({ currentTime: frameTime }),
    });
    const nextFrame = () => {
      frameTime += 16;
      flushAnimationFrame();
    };
    const slowSearch = ROUTE_SEARCH_BUDGET_MS * 0.75;
    const routeArcSpy = vi.fn((from: Point, to: Point) => {
      clock += slowSearch;
      return straightArrowPath(from, { x: to.x, y: to.y + 1 });
    });
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const overlay = (prefix: string, y: number): ArrowRouteRequest[] => Array.from({ length: 3 }, (_, index) => ({
      key: `${prefix}-${index}`,
      from: { x: index * 40, y },
      to: { x: index * 40 + 300, y: y + 20 },
      obstacles: [],
      excludeIds: [],
      strokeWidth: 4,
    }));
    const attack = overlay("attack", 100);
    const block = overlay("block", 400);
    renderHook(() => useCachedArrowRoutes(attack, NO_GROWING, router));
    renderHook(() => useCachedArrowRoutes(block, NO_GROWING, router));

    // Two searches fit the frame's budget (the second ends past it); the
    // second overlay waits instead of adding its own searches to this frame.
    expect(routeArcSpy).toHaveBeenCalledTimes(2);

    for (let frame = 0; frame < 20 && routeArcSpy.mock.calls.length < 6; frame++) {
      const before = routeArcSpy.mock.calls.length;
      nextFrame();
      expect(routeArcSpy.mock.calls.length - before).toBeLessThanOrEqual(2);
    }
    expect(routeArcSpy).toHaveBeenCalledTimes(6);
    if (timeline) Object.defineProperty(document, "timeline", timeline);
    else delete (document as { timeline?: unknown }).timeline;
  });

  it("caps full route searches per render and routes every arrow over later frames", () => {
    const count = 30;
    const routedPath = (request: ArrowRouteRequest): string => {
      const { from, to } = request;
      const dx = to.x - from.x;
      const dy = to.y - from.y;
      const controlX = (from.x + to.x) / 2 + dy * 0.5;
      const controlY = (from.y + to.y) / 2 - dx * 0.5;
      return `M ${from.x} ${from.y} Q ${controlX} ${controlY} ${to.x} ${to.y}`;
    };
    let requests: ArrowRouteRequest[] = Array.from({ length: count }, (_, index) => ({
      key: `arrow-${index}`,
      from: { x: index * 10, y: 100 },
      to: { x: index * 10 + 300, y: 120 + index },
      obstacles: [],
      excludeIds: [],
      strokeWidth: 4,
    }));
    const routeArcSpy = vi.fn((from: Point, to: Point) => routedPath({
      key: "",
      from,
      to,
      obstacles: [],
      excludeIds: [],
      strokeWidth: 4,
    }));
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const { result, rerender } = renderHook(() =>
      useCachedArrowRoutes(requests, NO_GROWING, router));

    // The first render searches at most the budget; the rest draw the plain
    // arc at once and are routed on later frames.
    expect(routeArcSpy).toHaveBeenCalledTimes(MAX_FULL_ROUTES_PER_RENDER);
    expect(result.current.size).toBe(count);
    requests.forEach((request, index) => {
      expect(result.current.get(request.key)).toBe(
        index < MAX_FULL_ROUTES_PER_RENDER
          ? routedPath(request)
          : straightArrowPath(request.from, request.to),
      );
    });

    const drain = (totalSearches: number) => {
      let previous = routeArcSpy.mock.calls.length;
      const allRouted = () => routeArcSpy.mock.calls.length === totalSearches
        && requests.every((request) => result.current.get(request.key) === routedPath(request));
      for (let frame = 0; frame < 60 && !allRouted(); frame++) {
        flushAnimationFrame();
        const searches = routeArcSpy.mock.calls.length;
        expect(searches - previous).toBeLessThanOrEqual(MAX_FULL_ROUTES_PER_RENDER);
        previous = searches;
      }
      expect(routeArcSpy).toHaveBeenCalledTimes(totalSearches);
      for (const request of requests) {
        expect(result.current.get(request.key)).toBe(routedPath(request));
      }
      expect(rafCallbacks.size).toBe(0);
    };
    drain(count);

    // The same cap applies when every existing arrow's geometry changes at
    // once after movement settles.
    act(() => { vi.advanceTimersByTime(100); });
    requests = requests.map((request, index) => ({
      ...request,
      from: { x: request.from.x + 20, y: request.from.y - 15 },
      to: { x: request.to.x + 25 + index, y: request.to.y + 12 },
    }));
    const beforeChange = routeArcSpy.mock.calls.length;
    rerender();
    expect(routeArcSpy.mock.calls.length - beforeChange).toBe(MAX_FULL_ROUTES_PER_RENDER);
    requests.forEach((request, index) => {
      if (index >= MAX_FULL_ROUTES_PER_RENDER) {
        expect(result.current.get(request.key)).toBe(straightArrowPath(request.from, request.to));
      }
    });
    drain(count * 2);
  });

  it("glides at a faster animation setting below 1", () => {
    act(() => { usePreferencesStore.setState({ animationSpeedMultiplier: 0.5 }); });
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const routeArcSpy = vi.fn(() => queuedRoutes.shift() ?? newRoute);
    const router = {
      routeArc: routeArcSpy,
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const initial = arcRequest("a");
    const moved = arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 });
    const { result, rerender } = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, router),
      { initialProps: { requests: [initial] } },
    );
    act(() => { vi.advanceTimersByTime(100); });
    rerender({ requests: [moved] });
    expect(result.current.get("a")).toBe(glidePath(oldRoute, newRoute, 0, moved));

    const fastFrames = Math.ceil((ARROW_ROUTE_GLIDE_MS * 0.5) / FRAME_MS);
    flushAnimationFrames(fastFrames - 1);
    expect(result.current.get("a")).not.toBe(newRoute);
    flushAnimationFrame();
    expect(result.current.get("a")).toBe(newRoute);
  });

  it("clears timers and animation frames on unmount without updating afterwards", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});

    // A motion frame schedules the settle timer.
    const { routeArcSpy: timerArc, router: timerRouter } = makeRouter();
    const timerHook = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, timerRouter),
      { initialProps: { requests: [arcRequest("a")] } },
    );
    motion.cardsInMotion.mockReturnValue(true);
    act(() => { vi.advanceTimersByTime(16); });
    timerHook.rerender({ requests: [arcRequest("a", { x: 12, y: 20 })] });
    expect(timerArc).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    timerHook.unmount();
    expect(vi.getTimerCount()).toBe(0);

    // A settled replacement schedules a glide frame.
    motion.cardsInMotion.mockReturnValue(false);
    const oldRoute = "M 10 20 Q 60 80 110 20";
    const newRoute = "M 10 30 Q 60 0 110 30";
    const queuedRoutes = [oldRoute, newRoute];
    const glideRouter = {
      routeArc: vi.fn(() => queuedRoutes.shift() ?? newRoute),
      routeAttackArrow: vi.fn(routeAttackArrow),
    } as unknown as ArrowRouteRouter;
    const glideHook = renderHook(
      ({ requests }: { requests: ArrowRouteRequest[] }) =>
        useCachedArrowRoutes(requests, NO_GROWING, glideRouter),
      { initialProps: { requests: [arcRequest("a")] } },
    );
    act(() => { vi.advanceTimersByTime(100); });
    glideHook.rerender({ requests: [arcRequest("a", { x: 10, y: 30 }, { x: 110, y: 30 })] });
    expect(rafCallbacks.size).toBe(1);
    glideHook.unmount();
    expect(rafCallbacks.size).toBe(0);

    act(() => { vi.advanceTimersByTime(1000); });
    flushAnimationFrame();
    expect(rafCallbacks.size).toBe(0);
    expect(errors).not.toHaveBeenCalled();
  });
});
