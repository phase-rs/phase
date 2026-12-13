import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ATTACK_SPRING_OVERSHOOT, attackPeakScale, attackThrustPx, freeAttackRoom, useAttackStep } from "../attackSlide.ts";

/** The painted box of a seat's area. */
function area(seat: number, box: { left: number; top: number; right: number; bottom: number }, zoom = 1) {
  const element = document.querySelector<HTMLElement>(`[data-testid="player-area-${seat}"]`) ?? document.createElement("div");
  element.dataset.testid = `player-area-${seat}`;
  element.style.zoom = String(zoom);
  element.getBoundingClientRect = () => new DOMRect(box.left, box.top, box.right - box.left, box.bottom - box.top);
  if (!element.isConnected) document.body.append(element);
  return element;
}

/** A permanent 100x80 CSS px whose painted box starts at (left, top), in its seat's area. */
function permanent(seat: number, left: number, top: number, zoom = 1) {
  const card = document.createElement("div");
  card.dataset.permanentCard = "";
  Object.defineProperties(card, { offsetWidth: { value: 100 }, offsetHeight: { value: 80 } });
  card.getBoundingClientRect = () => new DOMRect(left, top, 100 * zoom, 80 * zoom);
  document.querySelector(`[data-testid="player-area-${seat}"]`)!.append(card);
  return card;
}

describe("free attack room: an attacker stays inside its own area", () => {
  afterEach(() => document.body.replaceChildren());

  // The line between the seats is the edge of the attacker's own area on the side it steps toward: any seat, any table.
  const seats = [
    { name: "the viewer at the bottom, stepping up", direction: -1 as const, box: { left: 0, top: 300, right: 800, bottom: 600 }, card: [350, 310] },
    { name: "an opponent at the top, stepping down", direction: 1 as const, box: { left: 0, top: 0, right: 800, bottom: 300 }, card: [350, 210] },
    { name: "a left pane of a four-seat table, stepping down", direction: 1 as const, box: { left: 0, top: 0, right: 400, bottom: 280 }, card: [100, 190] },
    { name: "a right pane of a four-seat table, stepping down", direction: 1 as const, box: { left: 400, top: 0, right: 800, bottom: 280 }, card: [600, 190] },
    { name: "a bottom-right pane, stepping up", direction: -1 as const, box: { left: 400, top: 320, right: 800, bottom: 600 }, card: [600, 330] },
  ];
  for (const seat of seats) {
    it(`stops at the edge for ${seat.name}`, () => {
      area(1, seat.box);
      // Both edges are 10 CSS px from the card's front, whichever way it steps.
      expect(freeAttackRoom(permanent(1, seat.card[0], seat.card[1]), seat.direction)).toBe(10);
    });
  }

  it("is never negative when the card already paints past the edge", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    expect(freeAttackRoom(permanent(1, 350, 240), 1)).toBe(0);
  });

  it("is none for a row that sits on the line", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    expect(freeAttackRoom(permanent(1, 350, 220), 1)).toBe(0);
  });

  it("counts the corners of the turned card", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    const attacker = permanent(1, 350, 200);
    const turned = 8 * Math.PI / 180;
    // The painted box is 100x80 at rest; turned, its lower edge reaches half of 100 sin + 80 cos below the centre.
    expect(freeAttackRoom(attacker, 1, 8)).toBeCloseTo(300 - (240 + (100 * Math.sin(turned) + 80 * Math.cos(turned)) / 2), 5);
  });

  it("answers in the card's own pixels inside a zoomed seat", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 }, 0.5);
    expect(freeAttackRoom(permanent(1, 350, 230, 0.5), 1)).toBe(60);
  });

  it("lets a card without a layout box take its usual step", () => {
    expect(freeAttackRoom(document.createElement("div"), 1)).toBe(Infinity);
    expect(freeAttackRoom(null, -1)).toBe(Infinity);
  });
});

describe("attack step", () => {
  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
  });

  it("is measured again when the seat's layout moves a card in front of an attacker that did not change", async () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    const rear = permanent(1, 350, 100); // painted 100..180: the whole step is free
    const ref = { current: rear };
    const { result } = renderHook(() => useAttackStep(ref, true, 1, 30, 0));
    expect(result.current).toBe(30);

    // The row wraps: a second line appears 12 px in front. The attacker itself neither renders nor resizes.
    await act(async () => {
      permanent(1, 360, 192);
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
    expect(result.current).toBe(Math.floor(12 / ATTACK_SPRING_OVERSHOOT));
  });
});

describe("lunge thrust", () => {
  it("is what the band asks for when there is room", () => {
    expect(attackThrustPx(30, 1.5, 200, 1.09, 40)).toBe(45);
  });

  it("keeps back what the peak scale grows the leading edge by", () => {
    // 20 px of room, a card 80 px tall (half 40) scaled 1.09 about its centre: 3.6 px of the room is the scale's.
    expect(attackThrustPx(30, 1.5, 20, 1.09, 40)).toBeCloseTo(20 - 3.6, 5);
  });

  it("is never negative when the room is smaller than the scale's reach", () => {
    expect(attackThrustPx(30, 1.5, 2, 1.135, 40)).toBe(0);
  });

  it("limits the peak scale to what the room holds", () => {
    expect(attackPeakScale(1.11, 200, 80)).toBe(1.11);
    expect(attackPeakScale(1.11, 4, 80)).toBeCloseTo(1.05, 5);
    expect(attackPeakScale(1.11, 0, 80)).toBe(1);
    // No layout box: the band's own scale.
    expect(attackPeakScale(1.11, Infinity, 0)).toBe(1.11);
  });

  it("aims the resting step short of the room by the spring's first overshoot", () => {
    expect(ATTACK_SPRING_OVERSHOOT).toBeGreaterThan(1.1);
    expect(30 / ATTACK_SPRING_OVERSHOOT).toBeLessThan(27.1);
  });
});

describe("free attack room: no other card of the seat is stepped over", () => {
  afterEach(() => document.body.replaceChildren());

  it("ends where the next line in front begins (a rear row of an opponent, stepping down)", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    const rear = permanent(1, 350, 100); // painted 100..180
    permanent(1, 360, 192); // the front line, 12 px below
    expect(freeAttackRoom(rear, 1)).toBe(12);
  });

  it("ends where the next line in front begins (a rear row of the viewer, stepping up)", () => {
    area(1, { left: 0, top: 300, right: 800, bottom: 600 });
    const rear = permanent(1, 350, 440); // painted 440..520
    permanent(1, 360, 340); // the front line above: painted 340..420, 20 px above
    expect(freeAttackRoom(rear, -1)).toBe(20);
  });

  it("leaves no room toward a card in front that the attacker's box already meets", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    const rear = permanent(1, 350, 100); // painted 100..180
    permanent(1, 360, 176); // the line in front, 4 px into it
    expect(freeAttackRoom(rear, 1)).toBe(0);
  });

  it("is not limited by a card beside it or by a card behind it", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    const front = permanent(1, 350, 150); // 150..230, the line is at 300
    permanent(1, 600, 190); // beside: no horizontal overlap
    permanent(1, 360, 40); // behind
    expect(freeAttackRoom(front, 1)).toBe(70);
  });

  it("takes a neighbour that stepped forward itself where its layout puts it", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    const rear = permanent(1, 350, 100);
    const ahead = permanent(1, 360, 232);
    // The card in front is an attacker already 20 px along its step: painted at 232, its layout place is 212.
    ahead.style.transform = "translateY(20px)";
    const real = window.getComputedStyle;
    const spy = vi.spyOn(window, "getComputedStyle").mockImplementation((el, pseudo) => {
      const style = real(el, pseudo);
      return el === ahead ? new Proxy(style, { get: (target, key) => (key === "transform" ? "matrix(1, 0, 0, 1, 0, 20)" : Reflect.get(target, key)) }) : style;
    });
    expect(freeAttackRoom(rear, 1)).toBe(32);
    spy.mockRestore();
  });
});
