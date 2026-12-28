import { describe, expect, it } from "vitest";

import {
  boxOf, cardTipPoint, chooseBow, contains, curveOf, drawnPart, leanToward, cornersBetween, plateTipPoint, pointAlong, pointOn, reachToward,
  covers, tailPoint, uncovered, type Box, type Label,
} from "../arrowGeometry.ts";
import type { LiveRect } from "../../hooks/useLiveElementRects.ts";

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
  const crossed = (bow: number, labels: readonly Label[]) => labels.filter((label) =>
    Array.from({ length: 100 }, (_, i) => pointOn(curveOf(from, tip, bow), i / 99)).some((point) => contains(label, point)));

  it("bends gently with nothing in the way, a long arrow for its length a little less", () => {
    expect(chooseBow(from, { x: 200, y: 400 }, [], [], [])).toBeCloseTo(0.15);
    expect(chooseBow(from, tip, [], [], [])).toBeCloseTo(80 / 600);
  });

  it("bends two arrows from one place to two targets apart when they would cross", () => {
    const [start, left, right] = [{ x: 215, y: 700 }, { x: 150, y: 100 }, { x: 260, y: 100 }];
    const first = curveOf(from, left, chooseBow(from, left, [], [], []));
    const at = (curve: typeof first, y: number) => Array.from({ length: 200 }, (_, i) => pointOn(curve, i / 199))
      .reduce((best, point) => (Math.abs(point.y - y) < Math.abs(best.y - y) ? point : best)).x;
    const unaware = curveOf(start, right, chooseBow(start, right, [], [], []));
    expect(at(unaware, 400), "on its own the second one crosses the first").toBeLessThan(at(first, 400));
    const second = curveOf(start, right, chooseBow(start, right, [], [], [first]));
    for (const y of [650, 550, 450, 400, 300, 200, 130]) expect(at(second, y), `at ${y}`).toBeGreaterThan(at(first, y));
  });

  it("bends the other way rather than off the screen", () => {
    const edge = [{ x: 20, y: 700 }, { x: 24, y: 100 }] as const;
    const curve = curveOf(...edge, chooseBow(...edge, [], [], []));
    for (let i = 0; i <= 20; i++) expect(pointOn(curve, i / 20).x).toBeGreaterThanOrEqual(4);
  });

  it("goes round another card's name, but not round its own", () => {
    const free = chooseBow(from, tip, [], [], []);
    const middle = pointOn(curveOf(from, tip, free), 0.5);
    const labels = [{ x: middle.x, y: middle.y, width: 110, height: 14, turn: 0, ids: ["7"] }];
    expect(crossed(free, labels)).not.toHaveLength(0);
    expect(crossed(chooseBow(from, tip, labels, ["9"], []), labels)).toHaveLength(0);
    expect(chooseBow(from, tip, labels, ["7"], [])).toBe(free);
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
