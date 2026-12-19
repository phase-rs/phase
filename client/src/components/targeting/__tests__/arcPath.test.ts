import { describe, expect, it } from "vitest";
import {
  getArcPath,
  routeArc,
  routeAttackArrow,
  trimArrowEndpoints,
  trimArrowToAim,
  trimArrowToPoint,
  CLOSE_ANCHOR_REACH,
  type Point,
} from "../arcPath";
import {
  ARROW_HEAD_MARKER_HEIGHT,
  ARROW_HEAD_REF_X,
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

describe("routeArc", () => {
  const from = { x: 0, y: 100 };
  const to = { x: 400, y: 100 };

  it("leaves the arc unchanged when there are no obstacles", () => {
    expect(routeArc(from, to, [])).toBe(getArcPath(from, to));
  });

  it("bows clear of a card whose name band the base arc crosses", () => {
    // Base arc dips to y=140 at x=200; the card's top name band is 130..150.
    const card = { id: "200", left: 160, top: 130, width: 80, height: 100 };
    const routed = routeArc(from, to, [card], { strokeWidth: 3 });

    expect(routed).not.toBe(getArcPath(from, to));
    expect(routed.startsWith(`M ${from.x} ${from.y} Q `)).toBe(true);
    expect(routed.endsWith(`${to.x} ${to.y}`)).toBe(true);
    for (const point of sampleArc(routed)) {
      const inNameBand = point.x >= card.left && point.x <= card.left + card.width
        && point.y >= card.top && point.y <= card.top + card.height * 0.2;
      expect(inNameBand).toBe(false);
    }
    // Flipping to the other side and bowing the same amount clears the card.
    const values = routed.match(/-?\d+(?:\.\d+)?/g)?.map(Number) ?? [];
    expect(values[3]).toBeLessThan(from.y);
  });

  it("never treats the source or target card as an obstacle", () => {
    const source = { id: 100, left: 160, top: 130, width: 80, height: 100 };
    const target = { id: 200, left: 180, top: 135, width: 80, height: 100 };
    expect(routeArc(from, to, [source, target], { excludeIds: [100, 200] }))
      .toBe(getArcPath(from, to));
  });

  it("avoids a pile's count badge on the base arc without leaving the bounds", () => {
    // The bounds contain the base arc, so only the badge forces a reroute.
    const bounds = { left: -20, top: 60, width: 440, height: 100 };
    const pile = {
      id: "pile",
      left: 180,
      top: 95,
      width: 80,
      height: 80,
      countBand: { left: 0.05, top: 0.3, right: 0.35, bottom: 0.95 },
    };
    const countLeft = pile.left + pile.width * 0.05;
    const countRight = pile.left + pile.width * 0.35;
    const countTop = pile.top + pile.height * 0.3;
    const countBottom = pile.top + pile.height * 0.95;
    const inCountBand = (point: Point) => point.x >= countLeft && point.x <= countRight
      && point.y >= countTop && point.y <= countBottom;

    // Reach guard: the bounds contain the base arc, and the base arc runs
    // through the badge, so only the badge can force the reroute.
    const basePoints = sampleArc(getArcPath(from, to), 400);
    expect(basePoints.some(inCountBand)).toBe(true);
    expect(basePoints.every((point) => point.x >= bounds.left && point.x <= bounds.left + bounds.width
      && point.y >= bounds.top && point.y <= bounds.top + bounds.height)).toBe(true);

    const routed = routeArc(from, to, [pile], { bounds, strokeWidth: 4 });
    const points = sampleArc(routed, 400);

    expect(routed).not.toBe(getArcPath(from, to));
    expect(points.some(inCountBand)).toBe(false);
    // The replacement stays inside the visible bounds and avoids the card's
    // name band as well.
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
      top: 95,
      width: 80,
      height: 80,
      countBand: { left: 0.05, top: 0.3, right: 0.35, bottom: 0.95 },
    };
    // Bounds that contain the base arc, so an unexcluded pile would only be
    // an obstacle through its bands; excluding it leaves the base route.
    const bounds = { left: -20, top: 60, width: 440, height: 100 };
    expect(routeArc(from, to, [pile], { excludeIds: ["101"], bounds, strokeWidth: 4 }))
      .toBe(getArcPath(from, to));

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
      top: 130,
      width: 80,
      height: 100,
    };
    expect(routeArc(from, to, [pile], { excludeIds: ["101"] })).toBe(getArcPath(from, to));
    expect(routeArc(from, to, [pile], { excludeIds: ["102"] })).toBe(getArcPath(from, to));
  });

  it("returns the base arc once only the arrival zone is crowded", () => {
    const start = { x: 0, y: 0 };
    const end = { x: 300, y: 0 };
    // Only the final ~24px of the base arc is within clearance of this card;
    // that arrival stretch cannot be rerouted, so it must not defeat the early
    // exit and sweep the dense bow set.
    const crowding = { id: "bar", left: 295, top: -20, width: 20, height: 30 };
    expect(routeArc(start, end, [crowding], { strokeWidth: 1 })).toBe(getArcPath(start, end));
  });

  it("keeps the arrowhead's back corners inside the bounds when the target is near the top edge", () => {
    const from = { x: 0, y: 0 };
    const to = { x: 10, y: 15 };
    const bounds = { left: -100, top: 0, width: 400, height: 200 };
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

    // The base bow arrives steeply downward at the target near the top edge,
    // swinging its head back corners out of the bounds. Another bow with the
    // same obstacle score arrives flatter/upward and keeps them inside.
    const base = getArcPath(from, to);
    expect(headBackCorners(base).some((corner) => corner.y < bounds.top)).toBe(true);

    const routed = routeArc(from, to, [], { bounds, strokeWidth });
    expect(routed).not.toBe(base);
    for (const corner of headBackCorners(routed)) {
      expect(corner.x).toBeGreaterThanOrEqual(bounds.left);
      expect(corner.x).toBeLessThanOrEqual(bounds.left + bounds.width);
      expect(corner.y).toBeGreaterThanOrEqual(bounds.top);
      expect(corner.y).toBeLessThanOrEqual(bounds.top + bounds.height);
    }
  });

  it("keeps a bow pushed toward the left edge inside the visible bounds", () => {
    const start = { x: 100, y: 0 };
    const end = { x: 100, y: 400 };
    const bounds = { left: 60, top: -20, width: 80, height: 440 };
    // This card blocks the right-hand and flatter bows, leaving the base bow
    // (which reaches x=60) as the unbounded choice. The bounds leave only
    // 5.25px of stroke room at x=60, so a route that stays inside must flatten
    // or move to the other side.
    const rightCard = { id: "right", left: 100, top: 140, width: 80, height: 120 };
    const strokeWidth = 6;
    const unbounded = routeArc(start, end, [rightCard], { strokeWidth });
    expect(Math.min(...sampleArc(unbounded, 400).map((point) => point.x)))
      .toBeLessThan(bounds.left + strokeWidth / 2);

    const routed = routeArc(start, end, [rightCard], { strokeWidth, bounds });
    expect(Math.min(...sampleArc(routed, 400).map((point) => point.x)))
      .toBeGreaterThanOrEqual(bounds.left + strokeWidth / 2);
  });

  it("avoids the side name band of a quarter-turned obstacle", () => {
    // A 60×84 card rotated clockwise 90° has 84×60 bounds; its name bar is now
    // the right-hand side (x = right - 0.2 × 84) and its P/T box is the
    // bottom-left corner, not the axis-aligned top strip.
    const centerX = 200;
    const centerY = 140;
    const tapped = {
      id: "tapped",
      left: centerX - 42,
      top: centerY - 30,
      width: 84,
      height: 60,
      outline: { width: 60, height: 84, angleDeg: 90 },
    };
    const routed = routeArc(from, to, [tapped], { strokeWidth: 1 });

    expect(routed).not.toBe(getArcPath(from, to));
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
    const bounds = { left: 40, top: 0, width: 120, height: 400 };
    // The card spans the whole visible width at mid-height, so every curve
    // that stays inside the bounds crosses its name band. A bow outside the
    // bounds can pass the card's side without crossing the band.
    const barrier = { id: "barrier", left: 40, top: 180, width: 120, height: 40 };
    const routed = routeArc(start, end, [barrier], { bounds, strokeWidth: 4 });
    const points = sampleArc(routed, 400);

    // Reach guard: the base curve stays in bounds and crosses the name band.
    expect(sampleArc(getArcPath(start, end), 400).some((point) => (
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

  it("counts the painted arrowhead over a protected band even when the centreline misses it", () => {
    const start = { x: 0, y: 100 };
    const end = { x: 400, y: 100 };
    const strokeWidth = 1;
    const base = getArcPath(start, end);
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
    expect(route.d).toBe(getArcPath(aimed, target));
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
    const unrelated = { ...overhang, id: "30", ids: ["30"], left: 185, top: 128, width: 40, height: 40 };
    const from = { x: 0, y: 100 };
    const to = { x: 400, y: 100 };
    expect(routeArc(from, to, [unrelated], { excludeIds: ["20"], strokeWidth: 4 }))
      .not.toBe(getArcPath(from, to));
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
    const aimed = trimArrowToPoint(smallLions, smallTarget).from;
    expect(landCrossings(getArcPath(aimed, smallTarget)).length).toBeGreaterThan(0);
    expect(landCrossings(route.d)).toEqual([]);
  });
});

describe("an end outside the visible bounds", () => {
  const bounds = { left: -20, top: 40, width: 440, height: 60 };
  const from = { x: 0, y: 80 };
  const to = { x: 400, y: 120 };
  // Twenty pixels below the bounds bottom (y = 100). The card's name band sits
  // at y = 40..52 and its P/T corner starts at y = 85.6, so an in-bounds upper
  // route crosses its art at y = 72..81 without hitting a band.
  const card = { id: "art", left: 120, top: 40, width: 160, height: 60 };
  const source = { id: "source", left: -69, top: 32, width: 63, height: 88 };

  it("routes routeArc to the requested end without crossing the art obstacle", () => {
    const routed = routeArc(from, to, [card], { bounds, strokeWidth: 4 });

    expect(routed.endsWith(`${to.x} ${to.y}`)).toBe(true);
    expect(sampleArc(routed, 400).some((point) => (
      point.x >= card.left && point.x <= card.left + card.width
      && point.y >= card.top && point.y <= card.top + card.height
    ))).toBe(false);
  });

  it("routes routeAttackArrow to the requested end without crossing the art obstacle", () => {
    const route = routeAttackArrow(source, to, [card], { bounds, strokeWidth: 4 });

    expect(route.d.endsWith(`${to.x} ${to.y}`)).toBe(true);
    expect(sampleArc(route.d, 400).some((point) => (
      point.x >= card.left && point.x <= card.left + card.width
      && point.y >= card.top && point.y <= card.top + card.height
    ))).toBe(false);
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
