import { describe, expect, it } from "vitest";
import {
  getArcPath,
  routeArc,
  routeAttackArrow,
  routeBlockArrow,
  blockArrowTailCandidates,
  straightArrowPath,
  trimArrowEndpoints,
  blockArrowEndpoints,
  trimArrowToAim,
  trimArrowToPoint,
  CLOSE_ANCHOR_REACH,
  type ArcObstacle,
  type Point,
} from "../arcPath";
import {
  ARROW_HEAD_MARKER_HEIGHT,
  ARROW_HEAD_REF_X,
  ARROW_HEAD_TIP_PROJECTION,
} from "../arrowVisuals";
import { parseArcRoutePath } from "../../../hooks/arrowRouteGlide";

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

/** Signed perpendicular control offset from the route's chord, in px. */
function controlOffset(d: string): number {
  const [fromX, fromY, cx, cy, toX, toY] = d.match(/-?\d+(?:\.\d+)?/g)?.map(Number) ?? [];
  const dx = toX - fromX;
  const dy = toY - fromY;
  const length = Math.hypot(dx, dy);
  return ((cx - fromX) * -dy + (cy - fromY) * dx) / length;
}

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
  it("draws the base path as a quadratic whose control point is the chord midpoint", () => {
    const from = { x: 10, y: 20 };
    const to = { x: 110, y: 40 };
    expect(straightArrowPath(from, to)).toBe("M 10 20 Q 60 30 110 40");
    for (const point of sampleArc(straightArrowPath(from, to))) {
      // A midpoint control gives the degenerate straight quadratic y = 20 + (x - 10) / 5.
      expect(point.y).toBeCloseTo(20 + (point.x - 10) / 5, 6);
    }
  });
});

describe("routeArc", () => {
  const from = { x: 0, y: 100 };
  const to = { x: 400, y: 100 };

  it("leaves the arrow straight when there are no obstacles", () => {
    expect(routeArc(from, to, [])).toBe(straightArrowPath(from, to));
  });

  it("stays straight across ordinary card art when no protected band is crossed", () => {
    // The card's middle art covers the straight line; its name band is above
    // and its P/T corner below, so nothing protected is crossed.
    const art = { id: "art", left: 160, top: 70, width: 80, height: 120 };
    const routed = routeArc(from, to, [art], { strokeWidth: 3 });
    expect(routed).toBe(straightArrowPath(from, to));
    expect(sampleArc(routed, 400).some((point) => (
      point.x > art.left && point.x < art.left + art.width
      && point.y > art.top + art.height * 0.2 && point.y < art.top + art.height * 0.76
    ))).toBe(true);
  });

  it("bends once, by the smallest clearing offset under 30% of the chord, off a name bar", () => {
    // Straight y=100 crosses the card's name band 85..105; nothing else is
    // protected. The bend must be a single quadratic whose control offset is
    // the smallest one that clears the band, and well under 30% of the chord.
    const card = { id: "200", left: 160, top: 85, width: 80, height: 100 };
    const routed = routeArc(from, to, [card], { strokeWidth: 3 });

    expect(routed).not.toBe(straightArrowPath(from, to));
    expect(routed).toMatch(/^M -?[\d.]+ -?[\d.]+ Q -?[\d.]+ -?[\d.]+ -?[\d.]+ -?[\d.]+$/);
    expect(routed.match(/ Q /g)).toHaveLength(1);
    expect(routed).not.toContain(" C ");
    expect(routed).not.toContain(" S ");

    const chord = Math.hypot(to.x - from.x, to.y - from.y);
    const offset = Math.abs(controlOffset(routed));
    expect(offset).toBeGreaterThan(0);
    expect(offset).toBeLessThan(chord * 0.3);

    const inNameBand = (point: Point) => point.x >= card.left && point.x <= card.left + card.width
      && point.y >= card.top && point.y <= card.top + card.height * 0.2;
    for (const point of sampleArc(routed, 200)) {
      expect(inNameBand(point)).toBe(false);
    }
    // Half the returned offset still crosses the band: the chosen bend is the
    // smallest clearing one the search can represent, not an arbitrary bow.
    const half = offset / 2;
    const sign = Math.sign(controlOffset(routed));
    const halfControl = { x: 200, y: 100 + sign * half };
    const halfPath = `M ${from.x} ${from.y} Q ${halfControl.x} ${halfControl.y} ${to.x} ${to.y}`;
    expect(sampleArc(halfPath, 400).some(inNameBand)).toBe(true);
  });

  it("never treats the source or target card as an obstacle", () => {
    const source = { id: 100, left: 160, top: 85, width: 80, height: 100 };
    const target = { id: 200, left: 180, top: 90, width: 80, height: 100 };
    expect(routeArc(from, to, [source, target], { excludeIds: [100, 200] }))
      .toBe(straightArrowPath(from, to));
  });

  it("avoids a pile's count badge and name bar with one gentle bend inside the bounds", () => {
    // The bounds contain the straight line, so the protected bands force the
    // reroute. The straight line runs through both the name bar and the badge.
    const bounds = { left: -20, top: 60, width: 440, height: 100 };
    const pile = {
      id: "pile",
      left: 180,
      top: 85,
      width: 80,
      height: 80,
      countBand: { left: 0.05, top: 0.1, right: 0.35, bottom: 0.95 },
    };
    const countLeft = pile.left + pile.width * 0.05;
    const countRight = pile.left + pile.width * 0.35;
    const countTop = pile.top + pile.height * 0.1;
    const countBottom = pile.top + pile.height * 0.95;
    const inCountBand = (point: Point) => point.x >= countLeft && point.x <= countRight
      && point.y >= countTop && point.y <= countBottom;

    // Reach guard: the bounds contain the straight line, and it runs through
    // the badge, so only the protected bands can force the reroute.
    const basePoints = sampleArc(straightArrowPath(from, to), 400);
    expect(basePoints.some(inCountBand)).toBe(true);
    expect(basePoints.every((point) => point.x >= bounds.left && point.x <= bounds.left + bounds.width
      && point.y >= bounds.top && point.y <= bounds.top + bounds.height)).toBe(true);

    const routed = routeArc(from, to, [pile], { bounds, strokeWidth: 4 });
    const points = sampleArc(routed, 400);

    expect(routed).not.toBe(straightArrowPath(from, to));
    expect(points.some(inCountBand)).toBe(false);
    for (const point of points) {
      expect(point.x).toBeGreaterThanOrEqual(bounds.left);
      expect(point.x).toBeLessThanOrEqual(bounds.left + bounds.width);
      expect(point.y).toBeGreaterThanOrEqual(bounds.top);
      expect(point.y).toBeLessThanOrEqual(bounds.top + bounds.height);
      const inNameBand = point.x >= pile.left && point.x <= pile.left + pile.width
        && point.y >= pile.top && point.y <= pile.top + pile.height * 0.2;
      expect(inNameBand).toBe(false);
    }
  });

  it("ignores a pile's count badge when the pile itself is the arrow source", () => {
    const pile = {
      id: "200",
      ids: ["200", "101", "102"],
      left: 180,
      top: 85,
      width: 80,
      height: 80,
      countBand: { left: 0.05, top: 0.1, right: 0.35, bottom: 0.95 },
    };
    // Bounds that contain the straight line, so an unexcluded pile would be
    // an obstacle through its bands; excluding it leaves the base route.
    const bounds = { left: -20, top: 60, width: 440, height: 100 };
    expect(routeArc(from, to, [pile], { excludeIds: ["101"], bounds, strokeWidth: 4 }))
      .toBe(straightArrowPath(from, to));

    // An attack from the pile's representative leaves it excluded too.
    const target = { x: 220, y: 400 };
    const bare = routeAttackArrow(pile, target, []);
    expect(routeAttackArrow(pile, target, [pile], { excludeIds: ["200"], strokeWidth: 4 }))
      .toEqual(bare);
  });

  it("excludes a grouped pile obstacle when any member it stands for is excluded", () => {
    // A collapsed pile is drawn as its representative card, but the arrow
    // source/target may be a covered member id.
    const pile = {
      id: "200",
      ids: ["200", "101", "102"],
      left: 160,
      top: 85,
      width: 80,
      height: 100,
    };
    expect(routeArc(from, to, [pile], { excludeIds: ["101"] })).toBe(straightArrowPath(from, to));
    expect(routeArc(from, to, [pile], { excludeIds: ["102"] })).toBe(straightArrowPath(from, to));
  });

  it("stays straight across a card near the target when only ordinary art is touched", () => {
    const start = { x: 0, y: 0 };
    const end = { x: 300, y: 0 };
    const crowding = { id: "bar", left: 295, top: -20, width: 20, height: 30 };
    expect(routeArc(start, end, [crowding], { strokeWidth: 1 }))
      .toBe(straightArrowPath(start, end));
  });

  it("keeps the arrowhead's back corners inside the bounds when the target is near the edge", () => {
    const from = { x: -300, y: 0 };
    const to = { x: 25, y: 400 };
    const bounds = { left: 0, top: 0, width: 400, height: 450 };
    const strokeWidth = 6;

    const headBackCorners = (d: string): Point[] => {
      const values = d.match(/-?\d+(?:\.\d+)?/g)?.map(Number) ?? [];
      const [, , controlX, controlY, tipX, tipY] = values;
      const tangentX = tipX - controlX;
      const tangentY = tipY - controlY;
      const tangentLength = Math.hypot(tangentX, tangentY);
      const ux = tangentX / tangentLength;
      const uy = tangentY / tangentLength;
      const nx = -uy;
      const ny = ux;
      const half = (ARROW_HEAD_MARKER_HEIGHT / 2) * strokeWidth;
      const back = ARROW_HEAD_REF_X * strokeWidth;
      return [
        { x: tipX - ux * back + nx * half, y: tipY - uy * back + ny * half },
        { x: tipX - ux * back - nx * half, y: tipY - uy * back - ny * half },
      ];
    };

    // The straight arrival at the target near the left edge swings one head
    // back corner outside the bounds. A gentle bend steepens the arrival so
    // the head footprint stays inside.
    const base = straightArrowPath(from, to);
    expect(headBackCorners(base).some((corner) => (
      corner.x < bounds.left || corner.x > bounds.left + bounds.width
      || corner.y < bounds.top || corner.y > bounds.top + bounds.height
    ))).toBe(true);

    const routed = routeArc(from, to, [], { bounds, strokeWidth });
    expect(routed).not.toBe(base);
    const chord = Math.hypot(to.x - from.x, to.y - from.y);
    expect(Math.abs(controlOffset(routed))).toBeLessThan(chord * 0.3);
    for (const corner of headBackCorners(routed)) {
      expect(corner.x).toBeGreaterThanOrEqual(bounds.left);
      expect(corner.x).toBeLessThanOrEqual(bounds.left + bounds.width);
      expect(corner.y).toBeGreaterThanOrEqual(bounds.top);
      expect(corner.y).toBeLessThanOrEqual(bounds.top + bounds.height);
    }
  });

  it("avoids the side name band of a quarter-turned obstacle", () => {
    // A 60×84 card rotated clockwise 90° has 84×60 bounds; its name bar is now
    // the right-hand side (x = right - 0.2 × 84) and its P/T box is the
    // bottom-left corner, not the axis-aligned top strip. The straight line
    // crosses that side band.
    const centerX = 200;
    const centerY = 100;
    const tapped = {
      id: "tapped",
      left: centerX - 42,
      top: centerY - 30,
      width: 84,
      height: 60,
      outline: { width: 60, height: 84, angleDeg: 90 },
    };
    const routed = routeArc(from, to, [tapped], { strokeWidth: 1 });

    expect(routed).not.toBe(straightArrowPath(from, to));
    const bandLeft = centerX + 42 - 84 * 0.2;
    for (const point of sampleArc(routed)) {
      const inSideNameBand = point.x >= bandLeft
        && point.x <= centerX + 42
        && point.y >= centerY - 30
        && point.y <= centerY + 30;
      expect(inSideNameBand).toBe(false);
    }
  });

  it("leaves the visible bounds rather than cross a name band when no in-bounds route is clean", () => {
    const start = { x: 100, y: 0 };
    const end = { x: 100, y: 400 };
    const bounds = { left: 70, top: 0, width: 60, height: 400 };
    // The card spans the whole visible width at mid-height, so every curve
    // that stays inside the bounds crosses its name band. A bend under 30% of
    // the chord can pass the card's side outside the bounds without crossing
    // the band.
    const barrier = { id: "barrier", left: 70, top: 180, width: 60, height: 40 };
    const routed = routeArc(start, end, [barrier], { bounds, strokeWidth: 4 });
    const points = sampleArc(routed, 400);
    expect(routed.match(/ Q /g)).toHaveLength(1);
    expect(routed).not.toContain(" C ");
    expect(routed).not.toContain(" S ");

    // Reach guard: the straight line stays in bounds and crosses the name band.
    expect(sampleArc(straightArrowPath(start, end), 400).some((point) => (
      point.x >= barrier.left && point.x <= barrier.left + barrier.width
      && point.y >= barrier.top && point.y <= barrier.top + barrier.height * 0.2
    ))).toBe(true);
    // band outranks out: crossing a name band is worse than leaving the board.
    expect(points.some((point) => point.x < bounds.left || point.x > bounds.left + bounds.width))
      .toBe(true);
    expect(points.some((point) => {
      if (
        point.x < barrier.left || point.x > barrier.left + barrier.width
        || point.y < barrier.top || point.y > barrier.top + barrier.height
      ) {
        return false;
      }
      const inNameBand = point.y <= barrier.top + barrier.height * 0.2;
      const inPtBox = point.x >= barrier.left + barrier.width * 0.6
        && point.y >= barrier.top + barrier.height * 0.76;
      return inNameBand || inPtBox;
    })).toBe(false);
  });

  it("stays inside the bounds and crosses card art rather than leave the bounds", () => {
    const start = { x: 0, y: 100 };
    const end = { x: 400, y: 100 };
    const bounds = { left: -20, top: 40, width: 460, height: 130 };
    // The card spans the whole visible band: every in-bounds route crosses its
    // middle-left art, while its name band is above the bounds and its P/T
    // corner far to the right. Leaving the bounds could avoid the art, but
    // out outranks cover.
    const card = { id: "art", left: -20, top: -30, width: 1200, height: 300 };
    const routed = routeArc(start, end, [card], { bounds, strokeWidth: 4 });
    const points = sampleArc(routed, 400);

    expect(points.every((point) => (
      point.x >= bounds.left && point.x <= bounds.left + bounds.width
      && point.y >= bounds.top && point.y <= bounds.top + bounds.height
    ))).toBe(true);
    expect(points.some((point) => (
      point.x >= card.left && point.x <= card.left + card.width
      && point.y >= card.top && point.y <= card.top + card.height
      && point.y > card.top + card.height * 0.2
      && (point.x < card.left + card.width * 0.6 || point.y < card.top + card.height * 0.76)
    ))).toBe(true);
  });

  it("bends the straight line when it crosses another arrow's head", () => {
    const start = { x: 0, y: 100 };
    const end = { x: 400, y: 100 };
    const strokeWidth = 2;
    const otherHeads = [{ x: 200, y: 100, strokeWidth }];
    const routed = routeArc(start, end, [], { otherHeads, strokeWidth });
    const half = (ARROW_HEAD_MARKER_HEIGHT * strokeWidth) / 2;

    expect(routed).not.toBe(straightArrowPath(start, end));
    expect(routed.match(/ Q /g)).toHaveLength(1);
    const offset = Math.abs(controlOffset(routed));
    expect(offset).toBeGreaterThan(0);
    expect(offset).toBeLessThan(Math.hypot(end.x - start.x, end.y - start.y) * 0.3);
    for (const point of sampleArc(routed, 400)) {
      const inHead = Math.abs(point.x - 200) <= half && Math.abs(point.y - 100) <= half;
      expect(inHead).toBe(false);
    }
  });

  it("ignores another arrow's head at the same tip when arrows converge", () => {
    const start = { x: 0, y: 100 };
    const end = { x: 400, y: 100 };
    const strokeWidth = 2;
    // Same tip: within one head length, so it must not bend the arrow.
    expect(routeArc(start, end, [], {
      otherHeads: [{ x: end.x, y: end.y, strokeWidth }],
      strokeWidth,
    })).toBe(straightArrowPath(start, end));
  });

  it("counts the painted arrowhead over a protected band even when the centreline misses it", () => {
    const start = { x: 0, y: 100 };
    const end = { x: 400, y: 100 };
    const strokeWidth = 1;
    const base = straightArrowPath(start, end);
    const values = base.match(/-?\d+(?:\.\d+)?/g)?.map(Number) ?? [];
    const [, , controlX, controlY, tipX, tipY] = values;
    const tangentX = tipX - controlX;
    const tangentY = tipY - controlY;
    const tangentLength = Math.hypot(tangentX, tangentY);
    const ux = tangentX / tangentLength;
    const uy = tangentY / tangentLength;
    const nx = -uy;
    const ny = ux;
    const half = (ARROW_HEAD_MARKER_HEIGHT / 2) * strokeWidth;
    const back = ARROW_HEAD_REF_X * strokeWidth;
    // The painted head's back corner, outside the centreline's path.
    const corner = {
      x: tipX - ux * back + nx * half,
      y: tipY - uy * back + ny * half,
    };
    const badge = {
      id: "badge",
      left: corner.x - 0.25,
      top: corner.y - 0.25,
      width: 0.5,
      height: 0.5,
      countBand: { left: 0, top: 0, right: 1, bottom: 1 },
    };
    // Reach guard: the centreline misses the badge; only the painted head
    // crosses it.
    expect(sampleArc(base, 400).some((point) => (
      point.x >= badge.left && point.x <= badge.left + badge.width
      && point.y >= badge.top && point.y <= badge.top + badge.height
    ))).toBe(false);

    const routed = routeArc(start, end, [badge], { strokeWidth });

    expect(routed).not.toBe(base);
  });
});

describe("routeAttackArrow", () => {
  // Savannah Lions above Grizzly Bears: every arc that leaves the aimed tail
  // point starts inside the Bears' name bar, so the tail itself must move.
  const lions = { id: "lions", left: 200, top: 167, width: 239, height: 192 };
  const bears = { id: "bears", left: 325, top: 360, width: 218, height: 164 };
  const target = { x: 576, y: 1014 };
  const nameBandBottom = bears.top + bears.height * 0.2;
  const ptLeft = bears.left + bears.width * 0.6;
  const ptTop = bears.top + bears.height * 0.76;

  function bandCrossings(d: string) {
    return sampleArc(d, 400).filter((point) => {
      if (
        point.x < bears.left || point.x > bears.left + bears.width
        || point.y < bears.top || point.y > bears.top + bears.height
      ) {
        return false;
      }
      return point.y <= nameBandBottom || (point.x >= ptLeft && point.y >= ptTop);
    });
  }

  it("chooses a tail and bow that keep the arrow off the name bar and P/T corner below the source", () => {
    const route = routeAttackArrow(lions, target, [lions, bears], {
      excludeIds: ["lions"],
      strokeWidth: 6,
    });

    expect(route.d.startsWith(`M ${route.from.x} ${route.from.y} Q `)).toBe(true);
    expect(route.d.endsWith(`${target.x} ${target.y}`)).toBe(true);
    // The aimed tail would start inside the Bears' name band.
    expect(bandCrossings(getArcPath(trimArrowToPoint(lions, target).from, target)).length)
      .toBeGreaterThan(0);
    expect(bandCrossings(route.d)).toEqual([]);
  });

  it("keeps the aimed tail when nothing is in the way", () => {
    const route = routeAttackArrow(lions, target, [], { strokeWidth: 6 });
    const aimed = trimArrowToPoint(lions, target).from;

    expect(route.from).toEqual(aimed);
    expect(route.d).toBe(straightArrowPath(aimed, target));
  });

  it("keeps an endpoint pile's overhanging count badge protected when the card body is excluded", () => {
    const pile = { id: "20", ids: ["20", "21"], left: 300, top: 400, width: 60, height: 84 };
    const overhang = {
      id: "20",
      ids: ["20", "21"],
      left: 288,
      top: 388,
      width: 32,
      height: 32,
      countBand: { left: 0, top: 0, right: 1, bottom: 1 },
      countOnly: true,
    };
    const target = { x: 100, y: 100 };
    const gap = 6;
    const aimed = trimArrowToPoint(pile, target, gap).from;
    // Reach guard: the aimed tail starts on the overhanging badge.
    expect(aimed.x).toBeGreaterThanOrEqual(overhang.left);
    expect(aimed.x).toBeLessThanOrEqual(overhang.left + overhang.width);
    expect(aimed.y).toBeGreaterThanOrEqual(overhang.top);
    expect(aimed.y).toBeLessThanOrEqual(overhang.top + overhang.height);

    const route = routeAttackArrow(pile, target, [pile, overhang], {
      excludeIds: ["20"],
      strokeWidth: 4,
      gap,
    });

    expect(route.from).not.toEqual(aimed);
    const tailOnBadge = route.from.x >= overhang.left
      && route.from.x <= overhang.left + overhang.width
      && route.from.y >= overhang.top
      && route.from.y <= overhang.top + overhang.height;
    expect(tailOnBadge).toBe(false);

    // An unrelated pile's badge stays protected for an arrow that excludes
    // only its own endpoints.
    const unrelated = { ...overhang, id: "30", ids: ["30"], left: 185, top: 90, width: 40, height: 40 };
    const from = { x: 0, y: 100 };
    const to = { x: 400, y: 100 };
    expect(routeArc(from, to, [unrelated], { excludeIds: ["20"], strokeWidth: 4 }))
      .not.toBe(straightArrowPath(from, to));
  });

  it("threads the 1024×768 three-player land row without crossing a name band or P/T corner", () => {
    // Measured 1024×768 3p viewport: the lifted Savannah Lions attacker, the
    // viewer's bar top at the life total, and the land row between them.
    const smallLions = { id: "lions", left: 18, top: 230, width: 168, height: 135 };
    const smallTarget = { x: 253, y: 702 };
    const lands = [
      { id: "island", left: 18, top: 550, width: 84, height: 71 },
      { id: "swamp", left: 120.86, top: 549.86, width: 84.17, height: 71.55 },
      { id: "reef", left: 225, top: 550, width: 80, height: 71 },
    ];
    const landCrossings = (d: string) => sampleArc(d, 400).flatMap((point) => (
      lands.filter((land) => {
        if (
          point.x < land.left || point.x > land.left + land.width
          || point.y < land.top || point.y > land.top + land.height
        ) {
          return false;
        }
        const inNameBand = point.y <= land.top + land.height * 0.2;
        const inPtBox = point.x >= land.left + land.width * 0.6
          && point.y >= land.top + land.height * 0.76;
        return inNameBand || inPtBox;
      }).map((land) => land.id)
    ));

    const route = routeAttackArrow(smallLions, smallTarget, lands, { strokeWidth: 6 });

    expect(route.d.startsWith(`M ${route.from.x} ${route.from.y} Q `)).toBe(true);
    expect(route.d.endsWith(`${smallTarget.x} ${smallTarget.y}`)).toBe(true);
    expect(route.d.match(/ Q /g)).toHaveLength(1);
    expect(route.d).not.toContain(" C ");
    expect(route.d).not.toContain(" S ");
    const aimed = trimArrowToPoint(smallLions, smallTarget).from;
    expect(landCrossings(straightArrowPath(aimed, smallTarget)).length).toBeGreaterThan(0);
    expect(landCrossings(route.d)).toEqual([]);
  });
});

describe("an end outside the visible bounds", () => {
  const bounds = { left: -20, top: 40, width: 440, height: 60 };
  const from = { x: 0, y: 80 };
  const to = { x: 400, y: 120 };
  // Twenty pixels below the bounds bottom (y = 100). The card's name band ends
  // at y = 76 and its P/T corner starts at y = 120.8, so the straight line
  // crosses only its art at y = 92..108 without hitting a protected band.
  const card = { id: "art", left: 120, top: 60, width: 160, height: 80 };
  const source = { id: "source", left: -69, top: 32, width: 63, height: 88 };

  it("keeps routeArc straight across the card art to the requested end", () => {
    const routed = routeArc(from, to, [card], { bounds, strokeWidth: 4 });

    expect(routed).toBe(straightArrowPath(from, to));
    expect(routed.endsWith(`${to.x} ${to.y}`)).toBe(true);
  });

  it("keeps routeAttackArrow straight across the card art to the requested end", () => {
    const route = routeAttackArrow(source, to, [card], { bounds, strokeWidth: 4 });

    expect(route.d).toBe(straightArrowPath(route.from, to));
    expect(route.d.endsWith(`${to.x} ${to.y}`)).toBe(true);
  });
});

describe("blockArrowEndpoints", () => {
  const gap = 6;
  it("leaves the blocker's top centre and lands inside the attacker, a third up from its bottom", () => {
    const blocker = { left: 100, top: 400, width: 80, height: 110 };
    const attacker = { left: 300, top: 100, width: 80, height: 120 };
    const { from, to } = blockArrowEndpoints(blocker, attacker, gap);
    expect(from).toEqual({ x: 140, y: 400 - gap });
    expect(to.x).toBe(340);
    expect(to.y).toBeCloseTo(220 - 40, 6);
  });

  it("mirrors when the attacker is below the blocker", () => {
    const blocker = { left: 100, top: 100, width: 80, height: 110 };
    const attacker = { left: 120, top: 400, width: 80, height: 120 };
    const { from, to } = blockArrowEndpoints(blocker, attacker, gap);
    expect(from).toEqual({ x: 140, y: 210 + gap });
    expect(to.y).toBeCloseTo(400 + 40, 6);
  });

  it("lands inside a turned attacker's visible outline", () => {
    const blocker = { left: 100, top: 400, width: 80, height: 110 };
    // A tapped 80x120 card turned 90 degrees: its painted box is 120x80 around the same centre (340, 155).
    const attacker = { left: 280, top: 115, width: 120, height: 80, outline: { width: 80, height: 120, angleDeg: 90 } };
    // Its visible half-height toward the blocker is 40 (the turned card's half-width).
    expect(blockArrowEndpoints(blocker, attacker, gap).to.y).toBeCloseTo(155 + 40 / 3, 6);
  });

  it("spreads several blockers' heads across the attacker, at least the spacing apart", () => {
    const attacker = { left: 300, top: 100, width: 100, height: 120 };
    const heads = [0, 1, 2].map((index) =>
      blockArrowEndpoints({ left: 100 + index * 150, top: 400, width: 80, height: 110 }, attacker, gap, index, 3, 24).to);
    expect(heads[0].x).toBeLessThan(heads[1].x);
    expect(heads[1].x).toBeCloseTo(350, 6);
    for (let index = 1; index < heads.length; index++) {
      expect(heads[index].x - heads[index - 1].x).toBeGreaterThanOrEqual(24);
    }
    for (const head of heads) {
      expect(head.x).toBeGreaterThan(300);
      expect(head.x).toBeLessThan(400);
    }
  });

  it("falls back to the facing edges when the cards overlap vertically", () => {
    const blocker = { left: 100, top: 200, width: 80, height: 110 };
    const attacker = { left: 400, top: 220, width: 80, height: 110 };
    expect(blockArrowEndpoints(blocker, attacker, gap)).toEqual(trimArrowEndpoints(blocker, attacker, gap, CLOSE_ANCHOR_REACH));
  });
});

describe("routeBlockArrow", () => {
  const gap = 6;
  const strokeWidth = 4;
  const minBend = 0.12;

  function inCardNameBand(point: Point, card: { left: number; top: number; width: number; height: number }) {
    return point.x >= card.left && point.x <= card.left + card.width
      && point.y >= card.top && point.y <= card.top + card.height * 0.2;
  }

  function inCountBand(
    point: Point,
    card: { left: number; top: number; width: number; height: number },
    band: { left: number; top: number; right: number; bottom: number },
  ) {
    return point.x >= card.left + card.width * band.left
      && point.x <= card.left + card.width * band.right
      && point.y >= card.top + card.height * band.top
      && point.y <= card.top + card.height * band.bottom;
  }

  it("leaves an ordinary block from the centre of the top edge", () => {
    const blocker = { left: 100, top: 400, width: 80, height: 110 };
    const attacker = { left: 100, top: 100, width: 80, height: 120 };
    const endpoints = blockArrowEndpoints(blocker, attacker, gap);
    const blockerObstacle: ArcObstacle = { id: "blocker", ...blocker };
    const route = routeBlockArrow(blocker, endpoints.from, endpoints.to, [blockerObstacle], {
      excludeIds: ["attacker"],
      strokeWidth,
      gap,
      minBend,
    });

    expect(route.from).toEqual(endpoints.from);
    expect(route.from.x).toBe(blocker.left + blocker.width / 2);
    expect(sampleArc(route.d, 200).some((point) => inCardNameBand(point, blocker))).toBe(false);
  });

  it("keeps the blocker's own name bar protected with the target far to the left", () => {
    // A quarter-turned blocker whose name band is its left edge; a target far
    // left and just below makes the previous centre-tail gentle bend run
    // across that band.
    const blocker = {
      left: 158,
      top: 270,
      width: 84,
      height: 60,
      outline: { width: 60, height: 84, angleDeg: -90 },
    };
    const attacker = { left: -600, top: 331, width: 80, height: 120 };
    const endpoints = blockArrowEndpoints(blocker, attacker, gap);
    const blockerObstacle: ArcObstacle = { id: "blocker", ...blocker };
    const inSideNameBand = (point: Point) => (
      point.x >= blocker.left && point.x <= blocker.left + 84 * 0.2
      && point.y >= blocker.top && point.y <= blocker.top + blocker.height
    );

    // Reach guard: the old route excluded the blocker, so its first gentle
    // bend crossed the blocker's own name band.
    const blockerExcluded = routeArc(endpoints.from, endpoints.to, [], {
      strokeWidth,
      gap,
      minBend,
    });
    expect(sampleArc(blockerExcluded, 400).some(inSideNameBand)).toBe(true);

    const route = routeBlockArrow(blocker, endpoints.from, endpoints.to, [blockerObstacle], {
      excludeIds: ["attacker"],
      strokeWidth,
      gap,
      minBend,
    });

    expect(sampleArc(route.d, 400).some(inSideNameBand)).toBe(false);
  });

  it("routes around a neighbouring card's name and count bands lying across the centre-top route", () => {
    const blocker = { left: 100, top: 400, width: 80, height: 110 };
    const attacker = { left: 110, top: 100, width: 80, height: 120 };
    const endpoints = blockArrowEndpoints(blocker, attacker, gap);
    const blockerObstacle: ArcObstacle = { id: "blocker", ...blocker };
    const neighbour = { left: 110, top: 300, width: 70, height: 80 };
    const countBand = { left: 0.05, top: 0.2, right: 0.35, bottom: 0.9 };
    const neighbourObstacle: ArcObstacle = { id: "neighbour", ...neighbour, countBand };
    const inProtectedBand = (point: Point) => (
      inCardNameBand(point, neighbour) || inCountBand(point, neighbour, countBand)
    );

    // Reach guard: the centre-tail route cannot clear the neighbouring card
    // within the bend cap and runs across its protected bands.
    const centreOnly = routeArc(endpoints.from, endpoints.to, [neighbourObstacle], {
      excludeIds: ["attacker"],
      strokeWidth,
      gap,
      minBend,
    });
    expect(sampleArc(centreOnly, 400).some(inProtectedBand)).toBe(true);

    const route = routeBlockArrow(
      blocker,
      endpoints.from,
      endpoints.to,
      [blockerObstacle, neighbourObstacle],
      { excludeIds: ["attacker"], strokeWidth, gap, minBend },
    );

    // Whichever tail it leaves from, the chosen route clears the neighbour's name and count bands.
    expect(sampleArc(route.d, 400).some(inProtectedBand)).toBe(false);
  });

  it("offers quarter-edge, corner and upper side-edge tails toward a target more to the side", () => {
    const blocker = { left: 100, top: 400, width: 80, height: 110 };
    const endpoints = blockArrowEndpoints(
      blocker,
      { left: -900, top: 100, width: 80, height: 120 },
      gap,
    );
    const tails = blockArrowTailCandidates(blocker, endpoints.from, endpoints.to, gap);

    expect(tails[0]).toEqual(endpoints.from);
    expect(tails[1]).toEqual({ x: 120, y: 394 });
    // Near the corner toward the target, still on the facing edge.
    expect(tails[2]).toEqual({ x: 106, y: 394 });
    expect(tails[3]).toEqual({ x: 94, y: 427.5 });
  });
});

describe("routeArc minBend", () => {
  it("bends a clear arrow by at least the least bend, bowing upward", () => {
    const from = { x: 100, y: 400 };
    const to = { x: 400, y: 380 };
    const path = parseArcRoutePath(routeArc(from, to, [], { minBend: 0.12 }));
    expect(path).not.toBeNull();
    const dist = Math.hypot(to.x - from.x, to.y - from.y);
    const mid = { x: (from.x + to.x) / 2, y: (from.y + to.y) / 2 };
    expect(Math.hypot(path!.control.x - mid.x, path!.control.y - mid.y)).toBeGreaterThanOrEqual(dist * 0.12 - 1e-6);
    expect(path!.control.y).toBeLessThan(mid.y);
  });

  it("stays straight without it when nothing is in the way", () => {
    expect(routeArc({ x: 100, y: 400 }, { x: 400, y: 380 }, [])).toBe(straightArrowPath({ x: 100, y: 400 }, { x: 400, y: 380 }));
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
