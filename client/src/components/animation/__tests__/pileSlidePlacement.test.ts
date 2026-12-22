import { afterEach, describe, expect, it } from "vitest";

import { boxed, cardOnBoard, pileOnBoard } from "../../../test/helpers/pileOnBoard.ts";
import {
  measureSlideObstacles, overlapArea, pileSlideRest, poseBox, type SlideNumber, type SlideObstacle, stillNumberSpot,
} from "../pileSlidePlacement.ts";

const SCREEN = { left: 0, top: 0, right: 1000, bottom: 800 };
const PILE = { x: 400, y: 200, w: 60, h: 80, angleDeg: 0 };
const hard = (left: number, top: number, right: number, bottom: number): SlideObstacle =>
  ({ box: { left, top, right, bottom }, hard: true });
/** Painted above the board, as the stack is. */
const above = (...box: Parameters<typeof hard>): SlideObstacle => ({ ...hard(...box), above: true });

afterEach(() => document.body.replaceChildren());

describe("where a departing card rests", () => {
  it.each([[1, 1], [-1, -1]] as const)("goes toward the middle of the table when that side is free (%i)", (toward, side) => {
    const rest = pileSlideRest(PILE, toward, SCREEN, []);
    expect(rest).not.toBeNull();
    expect(Math.sign(rest!.y - PILE.y)).toBe(side);
    expect(rest!.x).toBe(PILE.x);
    expect(overlapArea(poseBox(rest!), poseBox(PILE))).toBe(0);
  });

  it("takes a free side when the middle and the far side are full", () => {
    const rest = pileSlideRest(PILE, 1, SCREEN, [hard(0, 245, 1000, 800), hard(0, 0, 1000, 155)]);
    expect(Math.abs(rest!.x - PILE.x)).toBeGreaterThan(PILE.w / 2);
    expect(rest!.y).toBe(PILE.y);
  });

  it("gets smaller rather than cover something it may not", () => {
    // 60 px between the pile and the wall: the full resting height does not fit, a smaller card does.
    const walls = [hard(0, 300, 1000, 800), hard(0, 0, 1000, 159), hard(0, 0, 369, 800), hard(431, 0, 1000, 800)];
    const rest = pileSlideRest(PILE, 1, SCREEN, walls);
    expect(rest!.h).toBeLessThan(PILE.h * 0.85);
    for (const { box } of walls) expect(overlapArea(poseBox(rest!), box)).toBe(0);
  });

  it("prefers covering another creature to covering a plate, and a clear spot to both", () => {
    const creature = { box: { left: 300, top: 245, right: 500, bottom: 340 }, hard: false };
    expect(pileSlideRest(PILE, 1, SCREEN, [creature])!.y).toBeLessThan(PILE.y);
    const walls = [hard(0, 0, 1000, 155), hard(0, 0, 369, 800), hard(431, 0, 1000, 244), hard(0, 360, 1000, 800)];
    expect(pileSlideRest(PILE, 1, SCREEN, [creature, ...walls])!.y).toBeGreaterThan(PILE.y);
  });

  it("stays on the screen beside an edge", () => {
    const corner = { ...PILE, x: 32, y: 42 };
    const rest = pileSlideRest(corner, -1, SCREEN, []);
    const box = poseBox(rest!);
    expect(Math.min(box.left, box.top)).toBeGreaterThanOrEqual(4);
  });

  it("answers no spot when every side is taken", () => {
    expect(pileSlideRest(PILE, 1, SCREEN, [hard(0, 0, 1000, 800)])).toBeNull();
  });

  it("takes no spot whose way there crosses what it may not cover, though the spot itself is free", () => {
    // A thin arrow between the pile and the free table below it, where the resting card would not touch it.
    const arrow = hard(300, 241, 500, 245);
    expect(pileSlideRest(PILE, 1, SCREEN, [])!.y).toBeGreaterThan(PILE.y);
    const rest = pileSlideRest(PILE, 1, SCREEN, [arrow]);
    expect(overlapArea(poseBox({ ...PILE, y: 200 + 40 + 34 + 6, h: 68, w: 51 }), arrow.box)).toBe(0);
    expect(rest!.y).toBeLessThanOrEqual(PILE.y);
  });

  it("does not count what the pile already covered, nor the pile's own count", () => {
    const underThePile = hard(380, 230, 420, 238);
    const count: SlideObstacle = { ...hard(362, 232, 382, 252), leftFrom: true };
    expect(pileSlideRest(PILE, 1, SCREEN, [underThePile])!.y).toBeGreaterThan(PILE.y);
    const rest = pileSlideRest(PILE, 1, SCREEN, [count])!;
    expect(overlapArea(poseBox(rest), count.box)).toBe(0);
  });

  it.each([["mostly", 390], ["by its edge", 427]])("does not leave from partly behind the stack (%s), though it may from under a neighbour", (_name, left) => {
    expect(pileSlideRest(PILE, 1, SCREEN, [above(left, 170, 700, 230)])).toBeNull();
    expect(pileSlideRest(PILE, 1, SCREEN, [hard(left, 170, 700, 230)])!.y).toBeGreaterThan(PILE.y);
  });

  it("still leaves past a stack that lies beside it", () => {
    expect(pileSlideRest(PILE, 1, SCREEN, [above(431, 0, 700, 800)])!.y).toBeGreaterThan(PILE.y);
  });

  it("keeps the number that rides on the card off everything too, on the screen, and clear of the count", () => {
    // The number stands out to the left of the card.
    const number: SlideNumber = {
      at: ({ x, y }) => ({ left: x - 60, right: x - 40, top: y - 10, bottom: y + 10 }),
      count: { left: 340, right: 360, top: 190, bottom: 210 },
    };
    const beside = hard(340, 260, 360, 300);
    expect(pileSlideRest(PILE, 1, SCREEN, [], number)!.x).toBe(PILE.x);
    const rest = pileSlideRest(PILE, 1, SCREEN, [beside], number)!;
    expect(overlapArea(number.at(rest), beside.box)).toBe(0);
    expect(overlapArea(number.at(rest), number.count)).toBe(0);
    expect(pileSlideRest(PILE, 1, SCREEN, [], { ...number, count: { left: 0, right: 1000, top: 0, bottom: 800 } })).toBeNull();
    const edge = pileSlideRest({ ...PILE, x: 35 }, 1, SCREEN, [], { ...number, count: { left: 0, right: 1, top: 0, bottom: 1 } })!;
    expect(number.at(edge).left).toBeGreaterThanOrEqual(0);
  });

  it("leaves a turned pile's own box free", () => {
    const turned = { ...PILE, angleDeg: 90 };
    const rest = pileSlideRest(turned, 1, SCREEN, []);
    expect(rest!.angleDeg).toBe(90);
    expect(rest!.y - PILE.y).toBeCloseTo(PILE.w / 2 + (PILE.w * 0.85) / 2 + 6);
  });
});

describe("what a departing card may not cover", () => {
  it("takes in what a creature in combat draws around itself", () => {
    const { pile } = pileOnBoard([1, 2, 3]);
    const blocker = cardOnBoard(20, 600);
    const arrow = boxed(document.createElement("div"), new DOMRect(600, 70, 63, 30));
    arrow.setAttribute("data-attack-arrow", "up");
    blocker.append(arrow);
    expect(measureSlideObstacles(pile, new Set([20]))).toContainEqual({ box: { left: 600, right: 663, top: 70, bottom: 188 }, hard: true });
  });

  /** An arrow from (0, 300) to (100, 300), two pixels wide. */
  function arrow(d: string, length: number) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("marker-end", "url(#head)");
    path.setAttribute("stroke-width", "2");
    path.setAttribute("d", d);
    Object.assign(path, {
      getTotalLength: () => length,
      getPointAtLength: (at: number) => {
        if (length === 0) throw new DOMException("The path is empty", "InvalidStateError");
        return { x: at, y: 300 };
      },
      getScreenCTM: () => ({ a: 1, b: 0, c: 0, d: 1, e: 0, f: 0 }),
    });
    svg.append(path);
    document.body.append(svg);
  }

  it("takes an arrow's painted width, and its head", () => {
    arrow("M0 300 L100 300", 100);
    const { pile } = pileOnBoard([1, 2, 3]);
    const boxes = measureSlideObstacles(pile, new Set()).filter(({ leftFrom }) => !leftFrom).map(({ box }) => box);
    expect(boxes[0].bottom - boxes[0].top).toBeGreaterThan(2);
    const tip = boxes[boxes.length - 1];
    expect(tip.right).toBeGreaterThanOrEqual(102);
    expect(tip.bottom - tip.top).toBeGreaterThanOrEqual(12);
  });

  it("takes the arrow layer's lines and heads", () => {
    arrow("M0 300 L100 300", 100);
    const line = document.querySelector("svg path")!;
    line.removeAttribute("marker-end");
    line.setAttribute("data-arrow-line", "");
    const head = boxed(document.createElement("div"), new DOMRect(96, 292, 16, 16));
    head.setAttribute("data-arrow-head", "");
    document.body.append(head);
    const { pile } = pileOnBoard([1, 2, 3]);
    const boxes = measureSlideObstacles(pile, new Set()).filter(({ leftFrom }) => !leftFrom).map(({ box }) => box);
    expect(boxes[0]).toMatchObject({ left: 96, right: 112, top: 292, bottom: 308 });
    expect(boxes.at(-1)!.right).toBeGreaterThan(100);
    expect(boxes.at(-1)!.bottom - boxes.at(-1)!.top).toBeLessThan(12);
  });

  it("passes over an arrow the arrow layer has faded out", () => {
    arrow("M0 300 L100 300", 100);
    const svg = document.querySelector("svg")!;
    const group = document.createElementNS("http://www.w3.org/2000/svg", "g");
    group.append(...svg.childNodes);
    const line = group.querySelector("path")!;
    line.removeAttribute("marker-end");
    line.setAttribute("data-arrow-line", "");
    const head = document.createElementNS("http://www.w3.org/2000/svg", "path");
    head.setAttribute("data-arrow-head", "");
    head.getBoundingClientRect = () => new DOMRect(96, 292, 16, 16);
    group.append(head);
    svg.append(group);
    const { pile } = pileOnBoard([1, 2, 3]);
    const arrows = () => measureSlideObstacles(pile, new Set()).filter(({ leftFrom }) => !leftFrom);
    group.setAttribute("opacity", "0.5");
    expect(arrows().length).toBeGreaterThan(1);
    group.setAttribute("opacity", "0");
    expect(arrows()).toHaveLength(0);
  });

  it.each([["", 0], ["M5 5", 0]])("passes over an arrow without a line (%j)", (d, length) => {
    arrow(d, length);
    const { pile } = pileOnBoard([1, 2, 3]);
    expect(measureSlideObstacles(pile, new Set()).every(({ leftFrom }) => leftFrom)).toBe(true);
  });

  it("counts the pile, its number, plates, hands, the stack, buttons and attackers as hard, and other cards as soft", () => {
    const { pile } = pileOnBoard([1, 2, 3, 4, 5]);
    for (const [name, value] of [
      ["data-player-hud", "0"], ["data-hand-card", ""], ["data-opponent-hand-card", "9"], ["data-testid", "stack-panel"],
    ]) {
      const el = boxed(document.createElement("div"), new DOMRect(0, 0, 10, 10));
      el.setAttribute(name, value);
      document.body.append(el);
    }
    const buttons = boxed(document.createElement("div"), new DOMRect(0, 0, 10, 10));
    buttons.className = "corner-action-panel";
    document.body.append(buttons);
    cardOnBoard(20);
    const attackers = cardOnBoard(30);
    attackers.dataset.groupedIds = "30 31";

    const obstacles = measureSlideObstacles(pile, new Set([31]));

    expect(obstacles.filter((obstacle) => obstacle.hard)).toHaveLength(8);
    expect(obstacles.filter((obstacle) => !obstacle.hard)).toHaveLength(1);
  });

  it("counts only the part of an opponent's hand that shows", () => {
    const { pile } = pileOnBoard([1, 2, 3]);
    const strip = boxed(document.createElement("div"), new DOMRect(0, 0, 500, 30));
    strip.setAttribute("data-opponent-hand-clip", "1");
    const card = boxed(document.createElement("div"), new DOMRect(100, -20, 60, 84));
    card.setAttribute("data-opponent-hand-card", "9");
    strip.append(card);
    document.body.append(strip);
    expect(measureSlideObstacles(pile, new Set())).toContainEqual({ box: { left: 100, right: 160, top: 0, bottom: 30 }, hard: true, above: true });
  });
});

describe("where a number that does not move stands", () => {
  const count = { left: 100, right: 120, top: 100, bottom: 120 };
  const boxAt = ({ x, y }: { x: number; y: number }) => ({ left: x - 15, right: x + 15, top: y - 10, bottom: y + 10 });

  it.each([
    ["in the open", count, []],
    ["at the right edge", { ...count, left: 970, right: 990 }, []],
    ["half over the top edge", { ...count, top: -10, bottom: 10 }, []],
    ["at the bottom edge", { ...count, top: 785, bottom: 805 }, []],
    ["beside a creature in combat", count, [hard(121, 90, 200, 130)]],
    ["partly behind the stack", count, [above(110, 90, 200, 130)]],
  ] as const)("is on the screen, off the count and off what may not be covered: %s", (_name, at, obstacles) => {
    const box = boxAt(stillNumberSpot(at, 30, 20, SCREEN, obstacles)!);
    expect(overlapArea(box, at)).toBe(0);
    expect(overlapArea(box, SCREEN)).toBe(600);
    for (const obstacle of obstacles) expect(overlapArea(box, obstacle.box)).toBe(0);
  });

  it("covers its neighbours when it must, but nothing above the board, and never leaves the screen", () => {
    expect(stillNumberSpot(count, 30, 20, SCREEN, [hard(121, 0, 1000, 800), hard(0, 0, 99, 800), hard(0, 0, 1000, 99), hard(0, 121, 1000, 800)]))
      .not.toBeNull();
    expect(stillNumberSpot(count, 30, 20, SCREEN, [above(60, 60, 200, 160)])).toBeNull();
    expect(stillNumberSpot(count, 30, 20, count, [])).toBeNull();
  });
});
