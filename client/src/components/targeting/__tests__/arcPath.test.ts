import { describe, expect, it } from "vitest";
import {
  getArcPath,
  straightArrowPath,
  trimArrowEndpoints,
  trimArrowToAim,
  trimArrowToPoint,
  CLOSE_ANCHOR_REACH,
  type Point,
} from "../arcPath";
import {
  ARROW_HEAD_TIP_PROJECTION,
} from "../arrowVisuals";

describe("getArcPath", () => {
  it("draws a quadratic arc between two distinct points with a finite control point", () => {
    const d = getArcPath({ x: 0, y: 0 }, { x: 100, y: 0 });
    expect(d.startsWith("M 0 0 Q ")).toBe(true);
    expect(d.endsWith("100 0")).toBe(true);
    // Every coordinate in the path must be a finite number (no NaN/Infinity).
    for (const n of d.match(/-?\d+(?:\.\d+)?|NaN|Infinity/g) ?? []) {
      expect(Number.isFinite(Number(n))).toBe(true);
    }
  });

  it("does not emit NaN when the endpoints are coincident (dist === 0)", () => {
    // A self-target or two anchors overlapping mid-layout gives from === to. The
    // perpendicular unit vector -dy/dist is 0/0 = NaN without a guard, which would
    // produce an invalid SVG `d` like "M 100 100 Q NaN NaN 100 100".
    const d = getArcPath({ x: 100, y: 100 }, { x: 100, y: 100 });
    expect(d).not.toContain("NaN");
    expect(d).toBe("M 100 100 L 100 100");
  });
});

function sampleArc(d: string, steps = 24): Point[] {
  const values = d.match(/-?\d+(?:\.\d+)?/g)?.map(Number) ?? [];
  const [fromX, fromY, cx, cy, toX, toY] = values;
  const points: Point[] = [];
  for (let index = 0; index <= steps; index++) {
    const t = index / steps;
    const inv = 1 - t;
    points.push({
      x: inv * inv * fromX + 2 * inv * t * cx + t * t * toX,
      y: inv * inv * fromY + 2 * inv * t * cy + t * t * toY,
    });
  }
  return points;
}

describe("straightArrowPath", () => {
  it("draws a straight line whose arrowhead point lands on the visible tip", () => {
    const from = { x: 10, y: 20 };
    const to = { x: 310, y: 420 };
    const tipProjection = ARROW_HEAD_TIP_PROJECTION * 2;
    const d = straightArrowPath(from, to, tipProjection);
    const points = sampleArc(d, 12);
    // Every sample lies on the segment from the tail to the tip.
    for (const point of points) {
      const cross = (point.x - from.x) * (to.y - from.y) - (point.y - from.y) * (to.x - from.x);
      expect(Math.abs(cross)).toBeLessThan(1e-6);
    }
    const end = points[points.length - 1];
    expect(Math.hypot(to.x - end.x, to.y - end.y)).toBeCloseTo(tipProjection, 6);
    expect(points[0]).toEqual(from);
  });

  it("never pulls back past the middle of a very short arrow, and never emits NaN", () => {
    expect(straightArrowPath({ x: 5, y: 5 }, { x: 5, y: 5 }, 4)).not.toContain("NaN");
    const end = sampleArc(straightArrowPath({ x: 0, y: 0 }, { x: 4, y: 0 }, 10), 2)[2];
    expect(end.x).toBeCloseTo(2, 6);
  });
});

describe("trimArrowEndpoints", () => {
  const gap = 6;

  it("connects the facing edges of two separated boxes, a gap short of each", () => {
    // Side by side: the line leaves the source's right edge and stops `gap`
    // before the target's left edge, so the notched head stays in front.
    const endpoints = trimArrowEndpoints(
      { left: 0, top: 0, width: 20, height: 20 },
      { left: 100, top: 0, width: 20, height: 20 },
    );
    expect(endpoints.from).toEqual({ x: 10 + 10 + gap, y: 10 });
    expect(endpoints.to).toEqual({ x: 110 - 10 - gap, y: 10 });
  });

  it("shrinks the gap instead of letting the ends cross on nearly touching boxes", () => {
    // Only 3px separate the facing edges; two full gaps would invert the arc.
    const endpoints = trimArrowEndpoints(
      { left: 0, top: 0, width: 20, height: 20 },
      { left: 23, top: 0, width: 20, height: 20 },
    );
    expect(endpoints.from.x).toBeCloseTo(20.5, 6);
    expect(endpoints.to.x).toBeCloseTo(22.5, 6);
    expect(endpoints.from.x).toBeLessThan(endpoints.to.x);
  });

  it("keeps the centres when the boxes overlap, rather than swapping the ends", () => {
    const endpoints = trimArrowEndpoints(
      { left: 0, top: 0, width: 100, height: 100 },
      { left: 20, top: 20, width: 100, height: 100 },
    );
    expect(endpoints.from).toEqual({ x: 50, y: 50 });
    expect(endpoints.to).toEqual({ x: 70, y: 70 });
  });

  it("keeps a coincident pair at its centre instead of emitting a reversed span", () => {
    const box = { left: 10, top: 20, width: 40, height: 60 };
    expect(trimArrowEndpoints(box, box)).toEqual({
      from: { x: 30, y: 50 },
      to: { x: 30, y: 50 },
    });
  });

  it("pulls only the target end back by the head tip projection", () => {
    const gap = 12;
    const strokeWidth = 12;
    const tipProjection = ARROW_HEAD_TIP_PROJECTION * strokeWidth;
    const source = { left: 0, top: 0, width: 20, height: 20 };
    const target = { left: 200, top: 0, width: 20, height: 20 };

    const endpoints = trimArrowEndpoints(source, target, gap, undefined, tipProjection);

    // Source keeps the base gap; target path end sits one gap plus the head
    // projection back, so the visible tip lands at the scaled gap (12px).
    expect(endpoints.from.x).toBeCloseTo(10 + 10 + gap, 6);
    expect(endpoints.to.x).toBeCloseTo(200 - gap - tipProjection, 6);
    expect(target.left - (endpoints.to.x + tipProjection)).toBeCloseTo(gap, 6);
  });

  it("meets a quarter-turned card's visible edge instead of its portrait box", () => {
    // Tapped 90°: the measured bounds are 84×60, but the card itself is 60×84,
    // so the arrow leaves through the turned card's 42 px half-height. The old
    // portrait-box answer stopped at 30 px, short of the visible edge.
    const tapped = {
      left: 0,
      top: 0,
      width: 84,
      height: 60,
      outline: { width: 60, height: 84, angleDeg: 90 },
    };
    const target = { left: 200, top: 20, width: 20, height: 20 };

    const endpoints = trimArrowEndpoints(tapped, target, 0);

    expect(endpoints.from.x).toBeCloseTo(42 + 42, 6);
    expect(endpoints.from.y).toBeCloseTo(30, 6);
  });

  it("intersects an arbitrarily tilted card's outline", () => {
    // A 60×84 card turned 30°: its ray leaves at 30 / cos 30° ≈ 34.64 px from
    // the centre, through the card's own turned edge. The bounding box alone
    // would answer with its 46.98 px half-width and put the head inside the
    // card.
    const radians = Math.PI / 6;
    const cos = Math.cos(radians);
    const sin = Math.sin(radians);
    const width = 60 * cos + 84 * sin;
    const height = 60 * sin + 84 * cos;
    const tilted = {
      left: 100 - width / 2,
      top: 100 - height / 2,
      width,
      height,
      outline: { width: 60, height: 84, angleDeg: 30 },
    };
    const target = { left: 300, top: 90, width: 20, height: 20 };

    const endpoints = trimArrowEndpoints(tilted, target, 0);

    expect(endpoints.from.x).toBeCloseTo(100 + 30 / cos, 6);
    expect(endpoints.from.y).toBeCloseTo(100, 6);
  });
});

describe("an arrow aimed inside its target body", () => {
  it("stops where the line to an off-centre aim enters the body edge", () => {
    const from = { left: 100, top: 200, width: 20, height: 20 };
    const plate = { left: 0, top: 0, width: 200, height: 50 };
    const aim = { x: 150, y: 25 };

    const { to } = trimArrowToAim(from, plate, aim, 0);

    expect(to.x).toBeCloseTo(110 + 40 * (160 / 185), 6);
    expect(to.y).toBeCloseTo(50, 6);
  });

  it("keeps an explicit target point and trims only the source", () => {
    const from = { left: 0, top: 0, width: 20, height: 20 };
    const point = { x: 100, y: 10 };

    const endpoints = trimArrowToPoint(from, point);

    expect(endpoints.from).toEqual({ x: 10 + 10 + 6, y: 10 });
    expect(endpoints.to).toEqual(point);
  });
});

describe("a card-to-card arrow between nearly touching cards", () => {
  // A blocker right under its attacker: 200x150 cards with a 6px gap.
  const blocker = { left: 0, top: 156, width: 200, height: 150 };
  const attacker = { left: 0, top: 0, width: 200, height: 150 };

  it("reaches into both cards so the arrow reads", () => {
    const { from, to } = trimArrowEndpoints(blocker, attacker, 4, CLOSE_ANCHOR_REACH);

    expect(from.y - to.y).toBeCloseTo(156 - 2 * 75 * CLOSE_ANCHOR_REACH);
  });

  it("keeps edge-to-edge ends when no reach is asked for", () => {
    const { from, to } = trimArrowEndpoints(blocker, attacker, 4);

    expect(from.y - to.y).toBeLessThan(6);
  });
});
