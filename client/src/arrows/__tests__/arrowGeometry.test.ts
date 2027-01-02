import { describe, expect, it, vi } from "vitest";

import {
  boxOf, cardTipPoint, chooseBow, contains, curveOf, drawnPart, fullBow, leanToward, cornersBetween, plateTipPoint, pointAlong, pointOn, reachToward,
  covers, tailPoint, uncovered, type Box, type Curve, type Label, type Point,
} from "../arrowGeometry.ts";
import { polygonOf } from "../../animation/tileShape.ts";
import type { LiveRect } from "../../hooks/useLiveElementRects.ts";

// The real outline, counted.
vi.mock("../../animation/tileShape.ts", async (original) => {
  const real = await original<typeof import("../../animation/tileShape.ts")>();
  return { ...real, polygonOf: vi.fn(real.polygonOf) };
});

const card = (x: number, y: number, turnDeg = 0): Box => ({ x, y, width: 160, height: 120, turn: turnDeg * Math.PI / 180 });
const ALONE = { slot: 0, count: 1 };

describe("ends on cards", () => {
  it.each([0, 7, 90, -90])("start and land inside a card turned by %i degrees, however many share it", (turn) => {
    const count = 19;
    for (let index = 0; index < count; index++) {
      const place = { slot: index - (count - 1) / 2, count };
      expect(contains(card(400, 700, turn), tailPoint(card(400, 700, turn), place, 1.15))).toBe(true);
      for (const [from, sideways] of [[{ x: 400, y: 900 }, false], [{ x: 900, y: 700 }, true]] as const) {
        expect(contains(card(400, 700, turn), cardTipPoint(card(400, 700, turn), place, sideways, leanToward(card(400, 700, turn), [from], sideways), 1.15))).toBe(true);
      }
    }
  });

  it("lands on the side it comes from", () => {
    const target = card(400, 200);
    expect(cardTipPoint(target, ALONE, false, leanToward(target, [{ x: 400, y: 800 }], false), 1).y).toBeGreaterThan(200);
    expect(cardTipPoint(target, ALONE, true, leanToward(target, [{ x: 0, y: 200 }], true), 1).x).toBeLessThan(400);
  });

  it("moves the row little by little as a card passes from one side to the other", () => {
    const at = (y: number) => leanToward(card(400, 200), [{ x: 850, y }, { x: 420, y: 500 }], false);
    expect(Math.abs(at(201) - at(199))).toBeLessThan(0.02);
    expect(leanToward(card(400, 200), [{ x: 0, y: 200 }, { x: 800, y: 200 }], true)).toBe(0);
  });

  it("copes with a card of which only an edge is left", () => {
    const edge = { ...card(400, 200), height: 0 };
    expect(leanToward(edge, [{ x: 900, y: 200 }], false)).toBe(0);
    expect(leanToward(edge, [{ x: 900, y: 210 }], false)).toBe(1);
  });

  it("reaches the edge of a turned card", () => {
    expect(reachToward(card(0, 0), { x: 500, y: 0 })).toBeCloseTo(80);
    expect(reachToward(card(0, 0, 90), { x: 500, y: 0 })).toBeCloseTo(60);
  });

  it("takes a turned card's own size from its outline", () => {
    expect(boxOf({ left: 0, top: 0, width: 120, height: 160, outline: { width: 160, height: 120, angleDeg: 90 } }))
      .toEqual({ x: 60, y: 80, width: 160, height: 120, turn: Math.PI / 2 });
  });
});

describe("uncovered", () => {
  it("keeps to the largest part of the card beside the panel", () => {
    // 160 by 120 around (400, 200); the panel covers its lower right.
    const part = uncovered(card(400, 200), { left: 350, top: 180, width: 400, height: 500 });
    expect(part).toEqual({ x: 400, y: 160, width: 160, height: 40, turn: 0 });
    expect(uncovered(card(400, 200), { left: 420, top: 100, width: 400, height: 500 }))
      .toEqual({ x: 370, y: 200, width: 100, height: 120, turn: 0 });
  });

  it("measures a card lying on its side as it lies", () => {
    // 160 by 120 upright, so 120 wide and 160 high here.
    const part = uncovered(card(200, 200, 90), { left: 100, top: 210, width: 300, height: 400 });
    expect(part.x).toBeCloseTo(200);
    expect(part.width).toBeCloseTo(120);
    expect(part.y).toBeCloseTo(165);
    expect(part.height).toBeCloseTo(90);
    expect(covers({ left: 100, top: 210, width: 300, height: 400 }, part)).toBe(false);
  });

  it.each([12, -12, 33])("finds room on the painted outline of a card tilted %s degrees", (degrees) => {
    const tilted = card(400, 200, degrees);
    // All but a strip of the card's bounds is covered, from each side in turn.
    const reach = (160 * Math.abs(Math.cos(tilted.turn)) + 120 * Math.abs(Math.sin(tilted.turn))) / 2;
    for (const cover of [
      { left: 400 - reach + 20, top: -400, width: 900, height: 1200 },
      { left: -600, top: -400, width: 1000 + reach - 20, height: 1200 },
    ]) {
      const part = uncovered(tilted, cover);
      expect(contains(tilted, part), "on the card").toBe(true);
      expect(covers(cover, part), "beside the cover").toBe(false);
      // The room around that point, where shared tips stand, is on the card too.
      for (const [u, v] of [[-1, -1], [1, -1], [1, 1], [-1, 1]]) {
        expect(contains(tilted, { x: part.x + u * part.width * 0.499, y: part.y + v * part.height * 0.499 })).toBe(true);
      }
    }
  });

  describe("on a tilted card that its row cuts", () => {
    // 100 by 140 around (200, 300), tilted 12 degrees; the row ends 60px below its middle.
    const tilted: Box = { x: 200, y: 300, width: 100, height: 140, turn: 12 * Math.PI / 180 };
    const reach = (100 * Math.cos(tilted.turn) + 140 * Math.sin(tilted.turn)) / 2;
    const left = { left: 200 - reach, top: 200, width: 2 * reach, height: 160 };
    const shows = (view: LiveRect, cover: LiveRect | null) => {
      const part = uncovered(tilted, cover, view);
      expect(contains(tilted, part), "on the card").toBe(true);
      expect(covers(view, part), "in the row").toBe(true);
      return part;
    };
    const beside = (edge: number) => ({ left: edge, top: 0, width: 600, height: 700 });

    it.each([15, 8, 1])("points at the card beside a panel that leaves %spx of its bounds", (strip) => {
      const part = shows(left, beside(200 - reach + strip));
      // Under 14px there is no room beside the panel: the tip stays on the card, under it.
      if (strip >= 14) expect(part.x).toBeLessThan(200 - reach + strip);
    });

    it("keeps to the card where the row cuts its side, with and without a panel", () => {
      const side = { left: 200 - reach, top: 200, width: 30, height: 200 };
      shows(side, null);
      shows(side, { left: 0, top: 330, width: 600, height: 400 });
    });

    it("keeps to the row where only the row cuts the card", () => {
      shows(left, null);
    });
  });

  it("takes its tips to the row's edge without a jump as a tilted card scrolls out", () => {
    const tilted: Box = { x: 200, y: 300, width: 100, height: 140, turn: 12 * Math.PI / 180 };
    const width = 100 * Math.cos(tilted.turn) + 140 * Math.sin(tilted.turn);
    const height = 100 * Math.sin(tilted.turn) + 140 * Math.cos(tilted.turn);
    // One tip, and the outer one of three, as the row's edge rises past the card's top.
    for (const place of [{ slot: 0, count: 1 }, { slot: 1, count: 3 }]) {
      const tips = Array.from({ length: 61 }, (_, step) => {
        const shown = (60 - step) / 2;
        const view = { left: 200 - width / 2, top: 300 - height / 2, width, height: shown };
        return cardTipPoint(uncovered(tilted, null, view), place, false, 0, 1);
      });
      for (let i = 1; i < tips.length; i++) expect(Math.abs(tips[i].x - tips[i - 1].x)).toBeLessThan(6);
    }
  });

  it("is the upright part where the card lies a quarter turned", () => {
    const view = { left: 130, top: 300, width: 140, height: 50 };
    expect(uncovered(card(200, 300, 90), null, view)).toEqual({ x: 200, y: 325, width: 120, height: 50, turn: 0 });
  });

  it("moves its point without a jump while the card taps", () => {
    const cover = { left: 380, top: -400, width: 900, height: 1200 };
    const points = Array.from({ length: 181 }, (_, step) => uncovered(card(400, 200, step / 2), cover));
    for (let i = 1; i < points.length; i++) {
      expect(Math.hypot(points[i].x - points[i - 1].x, points[i].y - points[i - 1].y)).toBeLessThan(3);
    }
  });

  it("is the whole card where nothing covers it, or nearly all of it is covered", () => {
    expect(uncovered(card(400, 200), { left: 600, top: 0, width: 300, height: 900 })).toEqual(card(400, 200));
    expect(uncovered(card(400, 200), { left: 325, top: 0, width: 300, height: 900 })).toEqual(card(400, 200));
  });
});

describe("plateTipPoint", () => {
  const plate = { left: 300, top: 20, width: 200, height: 40 };
  /** The life total's middle, away from the plate's own both ways. */
  const LIFE = { x: 350, y: 30 };

  it("stops just short of the plate, level with the life total", () => {
    expect(plateTipPoint(plate, LIFE, { x: 900, y: 800 }, ALONE, 1)).toEqual({ x: 350, y: 64 });
    expect(plateTipPoint({ ...plate, top: 900 }, { x: 350, y: 910 }, { x: 900, y: 100 }, ALONE, 1)).toEqual({ x: 350, y: 896 });
    expect(plateTipPoint(plate, LIFE, { x: 900, y: 40 }, ALONE, 1)).toEqual({ x: 504, y: 30 });
    expect(plateTipPoint(plate, LIFE, { x: 100, y: 40 }, ALONE, 1)).toEqual({ x: 296, y: 30 });
  });

  it("keeps many tips apart and on the plate", () => {
    const tips = Array.from({ length: 30 }, (_, index) => plateTipPoint(plate, LIFE, { x: 900, y: 800 }, { slot: index - 14.5, count: 30 }, 1).x);
    expect(Math.min(...tips)).toBeGreaterThanOrEqual(300);
    expect(Math.max(...tips)).toBeLessThanOrEqual(500);
    const gaps = tips.slice(1).map((x, index) => x - tips[index]);
    expect(Math.min(...gaps)).toBeGreaterThan(4);
    const beside = Array.from({ length: 5 }, (_, index) => plateTipPoint(plate, LIFE, { x: 900, y: 40 }, { slot: index - 2, count: 5 }, 1).y);
    expect(Math.min(...beside)).toBeGreaterThanOrEqual(20);
    expect(Math.max(...beside)).toBeLessThanOrEqual(60);
    expect(Math.min(...beside.slice(1).map((y, index) => y - beside[index]))).toBeGreaterThan(4);
  });

  it("moves a full row with the life total", () => {
    const tip = (aim: number) => plateTipPoint(plate, { x: aim, y: 40 }, { x: 900, y: 800 }, { slot: -3.5, count: 8 }, 1).x;
    expect(tip(330) - tip(310)).toBeGreaterThan(2);
  });
});

describe("the way round a plate", () => {
  const plate = { left: 300, top: 20, width: 200, height: 40 };
  const places = { top: { x: 350, y: 16 }, right: { x: 504, y: 40 }, bottom: { x: 450, y: 64 }, left: { x: 296, y: 40 } };

  it.each(Object.entries(places).flatMap(([a, from]) => Object.entries(places).map(([b, to]) => [a, b, from, to] as const)))(
    "stays off it from %s to %s", (_a, _b, from, to) => {
      const path = [from, ...cornersBetween(plate, from, to, 1), to];
      for (let i = 0; i <= 50; i++) {
        const { x, y } = pointAlong(path, i / 50);
        expect(x > 300 && x < 500 && y > 20 && y < 60, `${x}, ${y}`).toBe(false);
      }
      expect(pointAlong(path, 0)).toEqual(from);
      expect(pointAlong(path, 1).x).toBeCloseTo(to.x);
      expect(pointAlong(path, 1).y).toBeCloseTo(to.y);
    });

  it("takes the shorter way", () => {
    expect(cornersBetween(plate, places.bottom, { x: 400, y: 16 }, 1).map(({ x }) => x)).toEqual([504, 504]);
    expect(cornersBetween(plate, { x: 310, y: 64 }, { x: 320, y: 16 }, 1).map(({ x }) => x)).toEqual([296, 296]);
  });
});

describe("chooseBow", () => {
  const from = { x: 200, y: 700 };
  const tip = { x: 200, y: 100 };
  /** Whether the straight stretch from `a` to `b` meets `label`'s box, in the box's frame. */
  const meets = (label: Label, a: Point, b: Point): boolean => {
    const cos = Math.cos(label.turn);
    const sin = Math.sin(label.turn);
    const at = (p: Point): [number, number] => {
      const dx = p.x - label.x;
      const dy = p.y - label.y;
      return [dx * cos + dy * sin, dy * cos - dx * sin];
    };
    const [ax, ay] = at(a);
    const [bx, by] = at(b);
    const [hw, hh] = [label.width / 2, label.height / 2];
    if (Math.max(ax, bx) < -hw || Math.min(ax, bx) > hw) return false;
    if (Math.max(ay, by) < -hh || Math.min(ay, by) > hh) return false;
    return Math.abs((bx - ax) * ay - (by - ay) * ax) <= hw * Math.abs(by - ay) + hh * Math.abs(bx - ax);
  };
  /** Whether the curve crosses any of `labels`: 256 stretches of it stay within 0.001 px,
   *  so a thin box between two points is still met. */
  const crossed = (bow: number, labels: readonly Label[], start = from, end = tip) => {
    const points = Array.from({ length: 257 }, (_, i) => pointOn(curveOf(start, end, bow), i / 256));
    return labels.filter((label) => points.slice(1).some((b, i) => meets(label, points[i], b)));
  };

  it("goes exactly straight with nothing in the way, short and long arrows", () => {
    expect(chooseBow(from, { x: 200, y: 400 }, [], [], [])).toBe(0);
    expect(chooseBow(from, tip, [], [], [])).toBe(0);
  });

  it("gives an arrow that fans out from a shared source the full bend", () => {
    expect(chooseBow(from, tip, [], [], [], null, true)).toBeCloseTo(fullBow(600));
  });

  it("keeps the full bend on a tie when arrows share a source", () => {
    const start = { x: 200, y: 100 };
    const end = { x: 200, y: 1060 };
    const label: Label = { x: 230, y: 580, width: 44, height: 16, turn: 0, ids: ["7"] };
    vi.stubGlobal("innerHeight", 1200);
    try {
      expect(chooseBow(start, end, [label], [], [])).toBe(0);
      expect(chooseBow(start, end, [label], [], [], null, true)).toBeCloseTo(-fullBow(960));
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("counts nothing for a box without an area", () => {
    const labels: Label[] = [[200, 250, 10, 10], [218, 250, 24, 10], [193.25, 250, 0, 0]]
      .map(([x, y, width, height], index) => ({ x, y, width, height, turn: 0, ids: [String(index)] }));
    expect(chooseBow({ x: 200, y: 400 }, { x: 200, y: 100 }, labels, [], [])).toBeCloseTo(0.3 * fullBow(300));
  });

  it("takes the smallest step round a narrow name on its straight line", () => {
    const label: Label = { x: 200, y: 400, width: 10, height: 10, turn: 0, ids: ["7"] };
    const chosen = chooseBow(from, tip, [label], [], []);
    expect(chosen).toBeCloseTo(0.3 * fullBow(600));
    expect(crossed(0, [label])).not.toHaveLength(0);
    expect(crossed(chosen, [label])).toHaveLength(0);
  });

  it("finds a thin name between the points of a long arrow", () => {
    const [longFrom, longTip] = [{ x: 200, y: 30 }, { x: 200, y: 730 }];
    // Six pixels tall, between points of the curve taken every 8 px (y = 380 and 387.95):
    // a check of points alone would let the straight arrow by.
    const label: Label = { x: 200, y: 384, width: 50, height: 6, turn: 0, ids: ["7"] };
    expect(crossed(0, [label], longFrom, longTip)).not.toHaveLength(0);
    const chosen = chooseBow(longFrom, longTip, [label], [], []);
    expect(chosen).toBeCloseTo(0.8 * fullBow(700));
    expect(crossed(chosen, [label], longFrom, longTip)).toHaveLength(0);
  });

  it("goes round a name as it lies on a turned card", () => {
    // A quarter turn lays this tall box across the straight line; upright it would miss it.
    const label: Label = { x: 230, y: 400, width: 10, height: 100, turn: Math.PI / 2, ids: ["7"] };
    const chosen = chooseBow(from, tip, [label], [], []);
    expect(chosen).toBeCloseTo(0.6 * fullBow(600));
    expect(crossed(0, [label])).toHaveLength(1);
    expect(crossed(chosen, [label])).toHaveLength(0);
  });

  it("takes an 80% bend where the smaller ones are not clear", () => {
    const labels: Label[] = [[200, 400, 56], [166, 250, 12], [234, 550, 12]]
      .map(([x, y, width], index) => ({ x, y, width, height: 10, turn: 0, ids: [String(index)] }));
    const chosen = chooseBow(from, tip, labels, [], []);
    expect(chosen).toBeCloseTo(0.8 * fullBow(600));
    expect(crossed(0, labels)).toHaveLength(1);
    expect(crossed(chosen, labels)).toHaveLength(0);
  });

  it.each([
    ["0.6 px into an upright name", { x: 207.4, y: 355, width: 16, height: 70, turn: 0 }, -0.3],
    ["0.6 px into a turned name", { x: 207.4, y: 355, width: 70, height: 16, turn: Math.PI / 2 }, -0.3],
    ["0.5 px into an upright name", { x: 207.5, y: 355, width: 16, height: 70, turn: 0 }, 0],
    ["0.5 px into a turned name", { x: 207.5, y: 355, width: 70, height: 16, turn: Math.PI / 2 }, 0],
    ["0.4 px into an upright name", { x: 207.6, y: 355, width: 16, height: 70, turn: 0 }, 0],
    ["0.4 px into a turned name", { x: 207.6, y: 355, width: 70, height: 16, turn: Math.PI / 2 }, 0],
  ])("takes a straight arrow running %s for crossing it only past half a pixel", (_, box, choice) => {
    const label: Label = { ...box, ids: ["7"] };
    expect(chooseBow({ x: 200, y: 300 }, { x: 200, y: 400 }, [label], [], [])).toBeCloseTo(choice * fullBow(100));
  });

  it("counts a name with a corner right on the stack panel's edge", () => {
    const panel = { left: 200, top: 300, width: 100, height: 200 };
    const halfCovered: Label = { x: 200, y: 400, width: 80, height: 80, turn: Math.PI / 4, ids: ["7"] };
    const start = { x: 198, y: 330 };
    const end = { x: 198, y: 470 };
    expect(chooseBow(start, end, [], [], [], panel)).toBe(0);
    expect(chooseBow(start, end, [halfCovered], [], [], panel)).toBeCloseTo(0.6 * fullBow(140));
  });

  it("counts a name the straight line runs along from inside, just past the graze", () => {
    // The line straddles the label vertically and runs just inside the graze.
    const along: Label = { x: 207.499999998, y: 350, width: 16, height: 160, turn: 0, ids: ["7"] };
    const start = { x: 200, y: 260 };
    const end = { x: 200, y: 440 };
    expect(chooseBow(start, end, [], [], [])).toBe(0);
    expect(chooseBow(start, end, [along], [], [])).toBeCloseTo(-0.3 * fullBow(180));
  });

  it("looks for the screen's edge at the same points of a curve as before", () => {
    // The 60% bend dips 0.004 px into the edge's margin halfway between the points looked at.
    const [start, end] = [{ x: 24.937645, y: 700 }, { x: 26.35698926229508, y: 219 }];
    const label: Label = { x: 105, y: 400, width: 190, height: 10, turn: 0, ids: ["7"] };
    const chosen = chooseBow(start, end, [label], [], []);
    expect(chosen).toBeCloseTo(0.6 * fullBow(481));
    expect(crossed(chosen, [label], start, end)).toHaveLength(0);
  });

  it("counts what shows of a name that lies partly under the stack panel, also on a turned card", () => {
    // A quarter turn lays it from x = 185 to 245; the panel covers it right of x = 210.
    const label: Label = { x: 215, y: 400, width: 10, height: 60, turn: Math.PI / 2, ids: ["7"] };
    const panel = { left: 210, top: 300, width: 100, height: 200 };
    expect(chooseBow(from, tip, [label], [], [], panel)).toBeCloseTo(-0.3 * fullBow(600));
  });

  // The panel's bottom left corner is at (500, 300), and only there does each straight line
  // pass through its name.
  it.each<[state: string, x: number, y: number, width: number, height: number, turn: number, start: Point, end: Point, counts: boolean]>([
    ["under the round of the corner", 517.5, 287.6, 65, 14, 0, { x: 570, y: 180 }, { x: 354, y: 540 }, false],
    ["past the round of the corner", 517.5, 291, 65, 14, 0, { x: 571.5, y: 180 }, { x: 355.5, y: 540 }, true],
    ["under the arc, the name showing below the panel", 513.5, 299.73, 8, 8, Math.PI / 4,
      { x: 450, y: 299.73 }, { x: 570, y: 299.73 }, false],
    ["under the arc, the name showing at the corner", 507.5, 266, 60, 14, Math.PI / 2,
      { x: 581, y: 197.5 }, { x: 383, y: 442.5 }, false],
  ])("counts a name only where the line passes it in sight: %s", (_, x, y, width, height, turn, start, end, counts) => {
    const label: Label = { x, y, width, height, turn, ids: ["7"] };
    const panel = { left: 500, top: 80, width: 160, height: 220 };
    expect(chooseBow(start, end, [label], [], []) !== 0, "without the panel the name is in the way").toBe(true);
    expect(chooseBow(start, end, [label], [], [], panel) !== 0).toBe(counts);
  });

  it("makes the stack panel's outline once for several names and arrows", () => {
    const panel = { left: 500, top: 80, width: 160, height: 520 };
    const upper: Label = { x: 500, y: 190, width: 60, height: 20, turn: 0, ids: ["7"] };
    const lower: Label = { ...upper, y: 450, ids: ["8"] };
    vi.mocked(polygonOf).mockClear();
    expect(chooseBow({ x: 480, y: 100 }, { x: 480, y: 300 }, [upper], [], [], panel)).not.toBe(0);
    expect(chooseBow({ x: 480, y: 350 }, { x: 480, y: 550 }, [lower], [], [], panel)).not.toBe(0);
    expect(polygonOf).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["well inside", 580, 190, 20, 100, 300],
    ["a pixel inside a side", 506, 190, 20, 100, 300],
    ["in a round corner", 509, 290, 10, 200, 340],
  ])("counts nothing for a name under the stack panel, %s, without making an outline", (_, x, y, height, above, below) => {
    const panel = { left: 500, top: 80, width: 160, height: 220 };
    const label: Label = { x, y, width: 10, height, turn: 0, ids: ["7"] };
    const [start, end] = [{ x, y: above }, { x, y: below }];
    expect(chooseBow(start, end, [label], [], [])).not.toBe(0);
    vi.mocked(polygonOf).mockClear();
    expect(chooseBow(start, end, [label], [], [], panel)).toBe(0);
    expect(polygonOf).not.toHaveBeenCalled();
  });

  it("still cuts a name that lies in a corner of the stack panel by its outline", () => {
    const panel = { left: 500, top: 80, width: 160, height: 220 };
    const label: Label = { x: 506, y: 90, width: 10, height: 20, turn: 0, ids: ["7"] };
    vi.mocked(polygonOf).mockClear();
    chooseBow({ x: 506, y: 60 }, { x: 506, y: 300 }, [label], [], [], panel);
    expect(polygonOf).toHaveBeenCalledTimes(1);
  });

  it("keeps clear of a name that shows in a round corner of the stack panel", () => {
    // The panel's bottom left corner is at (500, 250); the straight arrow crosses the name above it.
    const label: Label = { x: 526, y: 252, width: 50, height: 18, turn: 0, ids: ["7"] };
    const panel = { left: 500, top: 80, width: 160, height: 170 };
    const [start, end] = [{ x: 580, y: 210 }, { x: 220, y: 390 }];
    const curve = curveOf(start, end, chooseBow(start, end, [label], [], [], panel));
    // What the round outline leaves to see: outside the box, or past the 10 px arc of a corner.
    const shows = ({ x, y }: Point) => Math.hypot(Math.max(510 - x, 0, x - 650), Math.max(90 - y, 0, y - 240)) >= 10;
    const seen = (bow: Curve) => Array.from({ length: 2001 }, (_, i) => pointOn(bow, i / 2000))
      .some((point) => contains(label, point) && shows(point));
    expect(seen(curveOf(start, end, 0))).toBe(true);
    expect(seen(curve)).toBe(false);
  });

  it("takes a bend that only just clears a name", () => {
    const narrow: Label = { x: 200, y: 400, width: 10, height: 10, turn: 0, ids: ["7"] };
    // The 30% bend passes 0.02 px left of this one, on the side the straight line is on:
    // straight stretches between points of that curve would cut into it.
    const beside: Label = { x: 190.067, y: 418.75, width: 5, height: 2, turn: 0, ids: ["8"] };
    const chosen = chooseBow(from, tip, [narrow, beside], [], []);
    expect(chosen).toBeCloseTo(0.3 * fullBow(600));
    expect(crossed(0, [narrow, beside])).toEqual([narrow]);
    // The second is passed by less than the graze: what counts of it is half a pixel in from each side.
    expect(crossed(chosen, [narrow, { ...beside, width: beside.width - 1, height: beside.height - 1 }])).toHaveLength(0);
  });

  it("needs the deeper step when the first one still crosses the name", () => {
    const label: Label = { x: 200, y: 400, width: 30, height: 10, turn: 0, ids: ["7"] };
    const chosen = chooseBow(from, tip, [label], [], []);
    expect(chosen).toBeCloseTo(0.6 * fullBow(600));
    expect(crossed(0.3 * fullBow(600), [label])).not.toHaveLength(0);
    expect(crossed(chosen, [label])).toHaveLength(0);
  });

  it("goes past the full bend only where the full one still crosses a name", () => {
    const wide: Label = { x: 200, y: 400, width: 91, height: 15, turn: 0, ids: ["7"] };
    expect(crossed(fullBow(600), [wide])).not.toHaveLength(0);
    expect(chooseBow(from, tip, [wide], [], [])).toBeCloseTo(1.2 * fullBow(600));
    const narrower: Label = { ...wide, width: 70 };
    expect(crossed(1.2 * fullBow(600), [narrower])).toHaveLength(0);
    expect(chooseBow(from, tip, [narrower], [], [])).toBeCloseTo(fullBow(600));
  });

  it("stays straight when no bend crosses fewer names", () => {
    const start: Label = { x: 200, y: 700, width: 40, height: 40, turn: 0, ids: ["7"] };
    expect(crossed(0, [start])).not.toHaveLength(0);
    expect(crossed(fullBow(600), [start])).not.toHaveLength(0);
    expect(chooseBow(from, tip, [start], ["9"], [])).toBe(0);
  });

  it("prefers a bend that crosses fewer names, even if some remain", () => {
    const start: Label = { x: 200, y: 700, width: 40, height: 40, turn: 0, ids: ["7"] };
    const narrow: Label = { x: 200, y: 400, width: 10, height: 10, turn: 0, ids: ["7"] };
    const chosen = chooseBow(from, tip, [start, narrow], [], []);
    expect(chosen).toBeCloseTo(0.3 * fullBow(600));
    expect(crossed(0, [start, narrow])).toHaveLength(2);
    expect(crossed(chosen, [start, narrow])).toHaveLength(1);
  });

  it("bends two arrows apart when their straight routes would cross", () => {
    const [aFrom, aTip] = [{ x: 200, y: 300 }, { x: 330, y: 300 }];
    const [bFrom, bTip] = [{ x: 100, y: 500 }, { x: 500, y: 100 }];
    expect(chooseBow(aFrom, aTip, [], [], [])).toBe(0);
    expect(chooseBow(bFrom, bTip, [], [], [])).toBe(0);
    const first = curveOf(aFrom, aTip, 0);
    const at = (curve: typeof first, y: number) => Array.from({ length: 400 }, (_, i) => pointOn(curve, i / 399))
      .reduce((best, point) => (Math.abs(point.y - y) < Math.abs(best.y - y) ? point : best)).x;
    const straight = curveOf(bFrom, bTip, 0);
    expect(at(straight, 300), "the straight route crosses the first").toBeGreaterThan(aFrom.x);
    expect(at(straight, 300), "the straight route crosses the first").toBeLessThan(aTip.x);
    const bow = chooseBow(bFrom, bTip, [], [], [first]);
    expect(bow).toBeCloseTo(-0.6 * fullBow(Math.hypot(400, 400)));
    const second = curveOf(bFrom, bTip, bow);
    expect(at(second, 300), "the second bends past the end of the first").toBeGreaterThan(aTip.x);
  });

  it("takes the side that stays on screen when a name would pull it off", () => {
    const [nearFrom, nearTip] = [{ x: 20, y: 700 }, { x: 24, y: 100 }];
    const length = Math.hypot(nearTip.x - nearFrom.x, nearTip.y - nearFrom.y);
    const label: Label = { x: 22, y: 400, width: 30, height: 10, turn: 0, ids: ["7"] };
    expect(pointOn(curveOf(nearFrom, nearTip, 0.6 * fullBow(length)), 0.5).x, "the nearer side leaves the screen").toBeLessThan(4);
    const chosen = chooseBow(nearFrom, nearTip, [label], [], []);
    expect(chosen).toBeCloseTo(-0.6 * fullBow(length));
    const curve = curveOf(nearFrom, nearTip, chosen);
    for (let i = 0; i <= 20; i++) expect(pointOn(curve, i / 20).x).toBeGreaterThanOrEqual(4);
  });

  it("goes round another card's name, but not round its own", () => {
    const middle = pointOn(curveOf(from, tip, 0), 0.5);
    const labels: Label[] = [{ x: middle.x, y: middle.y, width: 40, height: 14, turn: 0, ids: ["7"] }];
    const bends = chooseBow(from, tip, labels, ["9"], []);
    expect(crossed(0, labels)).not.toHaveLength(0);
    expect(crossed(bends, labels)).toHaveLength(0);
    expect(bends).not.toBe(0);
    expect(chooseBow(from, tip, labels, ["7"], [])).toBe(0);
  });
});

it("draws a growing part of the same curve", () => {
  const whole = curveOf({ x: 0, y: 0 }, { x: 100, y: 200 }, 0.2);
  const half = drawnPart(whole, 0.5);
  expect(half.tip).toEqual(pointOn(whole, 0.5));
  const { x, y } = pointOn(half, 0.5);
  expect(x).toBeCloseTo(pointOn(whole, 0.25).x);
  expect(y).toBeCloseTo(pointOn(whole, 0.25).y);
});
