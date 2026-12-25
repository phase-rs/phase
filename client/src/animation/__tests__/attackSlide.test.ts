import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ATTACK_LUNGE_BANDS } from "../attackLunge.ts";
import { PERMANENT_SPRING, springPeakMultiplier } from "../../components/board/permanentSpring.ts";
import { ATTACK_SPRING_OVERSHOOT, attackPeakScale, attackStepPx, attackThrustPx, freeAttackRoom, shapeLunge, useAttackRoom } from "../attackSlide.ts";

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

/** A box that scrolls the cards in it and cuts them off at `top` and `bottom`. */
function scroller(parent: Element, top: number, bottom: number, cards: HTMLElement[]) {
  const box = document.createElement("div");
  box.setAttribute("data-card-swing-clip", "");
  box.getBoundingClientRect = () => new DOMRect(0, top, 800, bottom - top);
  parent.append(box);
  box.append(...cards);
  return box;
}

describe("free attack room: an attacker in a scrolling grid is not cut off", () => {
  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
  });

  it("stops at the edge of the grid, which cuts it off before its seat's edge does", () => {
    const seat = area(0, { left: 0, top: 300, right: 800, bottom: 600 });
    const card = permanent(0, 350, 364);
    expect(freeAttackRoom(card, -1)).toBe(64);
    scroller(seat, 360, 500, [card]);
    expect(freeAttackRoom(card, -1)).toBe(4);
    // Stepping down, the grid's lower edge is the nearer one.
    expect(freeAttackRoom(card, 1)).toBe(500 - 444);
  });

  it("takes no step from a line that is already partly scrolled away", () => {
    const seat = area(0, { left: 0, top: 300, right: 800, bottom: 600 });
    const card = permanent(0, 350, 340);
    scroller(seat, 360, 500, [card]);
    expect(freeAttackRoom(card, -1)).toBe(0);
  });

  it("keeps the seat's edge when that is the nearer one", () => {
    const seat = area(0, { left: 0, top: 300, right: 800, bottom: 600 });
    const card = permanent(0, 350, 310);
    scroller(seat, 280, 500, [card]);
    expect(freeAttackRoom(card, -1)).toBe(10);
  });

  it("measures in an open pile's drawer too, which lies outside every seat", () => {
    area(0, { left: 0, top: 300, right: 800, bottom: 600 });
    const card = permanent(0, 350, 112);
    const next = permanent(0, 350, 204);
    scroller(document.body, 100, 700, [card, next]);
    expect(freeAttackRoom(card, -1)).toBe(12);
    // Outside the seats only the grid's own edge counts: a card further down takes its usual step.
    expect(freeAttackRoom(next, -1)).toBe(104);
  });

  it("takes a counted pile in a drawer where its layout puts it, however far it has stepped", async () => {
    area(0, { left: 0, top: 300, right: 800, bottom: 600 });
    // 45 px below the drawer's edge, painted 13 px higher by the step its wrapper is taking.
    const card = permanent(0, 350, 132);
    const box = scroller(document.body, 100, 700, [card]);
    const visual = document.createElement("div");
    visual.dataset.groupVisual = "";
    visual.style.transform = "translateY(-13px)";
    box.append(visual);
    visual.append(card);
    const real = window.getComputedStyle;
    const spy = vi.spyOn(window, "getComputedStyle").mockImplementation((el, pseudo) => {
      const style = real(el, pseudo);
      return el === visual ? new Proxy(style, { get: (target, key) => (key === "transform" ? "matrix(1, 0, 0, 1, 0, -13)" : Reflect.get(target, key)) }) : style;
    });
    try {
      expect(freeAttackRoom(card, -1)).toBe(45);
      // The step the pile takes, after the watcher's own reading too, is the usual one.
      const ref = { current: card };
      const { result } = renderHook(() => useAttackRoom(ref, true, -1, 0));
      await act(async () => { await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))); });
      expect(attackStepPx(result.current.room, 30)).toBe(30);
    } finally {
      spy.mockRestore();
    }
  });

  it("stops at the edge of an opened pile's row that scrolls in place", () => {
    const seat = area(0, { left: 0, top: 300, right: 800, bottom: 600 });
    const card = permanent(0, 350, 364);
    const row = scroller(seat, 360, 500, [card]);
    row.removeAttribute("data-card-swing-clip");
    row.setAttribute("data-battlefield-row", "creatures");
    expect(freeAttackRoom(card, -1)).toBe(64);
    row.style.overflowY = "auto";
    expect(freeAttackRoom(card, -1)).toBe(4);
  });

  it.each([["in a seat", true], ["in a drawer", false]])("is measured again when the grid %s scrolls", async (_, inSeat) => {
    const seat = area(0, { left: 0, top: 300, right: 800, bottom: 900 });
    const card = permanent(0, 350, 400);
    const box = scroller(inSeat ? seat : document.body, 360, 700, [card]);
    const ref = { current: card };
    const { result } = renderHook(() => useAttackRoom(ref, true, -1, 0));
    const frames = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    // The watcher reads once as it starts; the reading after that is the scroll's.
    await act(async () => { await frames(); });
    expect(result.current.room).toBe(40);
    await act(async () => {
      card.getBoundingClientRect = () => new DOMRect(350, 375, 100, 80);
      box.dispatchEvent(new Event("scroll"));
      await frames();
    });
    // A seat follows the scroll frame by frame; a drawer waits until it rests, so that scrolling it redraws nothing.
    expect(result.current.room).toBe(inSeat ? 15 : 40);
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 200));
      await frames();
    });
    expect(result.current.room).toBe(15);
  });

  it("is not drawn again while its drawer scrolls and its step stays the same", async () => {
    area(0, { left: 0, top: 300, right: 800, bottom: 900 });
    const card = permanent(0, 350, 420);
    const box = scroller(document.body, 360, 700, [card]);
    const ref = { current: card };
    let renders = 0;
    const { result } = renderHook(() => {
      renders++;
      return useAttackRoom(ref, true, -1, 0);
    });
    const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
    await act(async () => { await frame(); await frame(); });
    expect(result.current.room).toBe(60);
    const drawn = renders;
    // Ten scrolled frames, a pixel each: the room shrinks, the step stays the whole 30 px.
    for (let step = 1; step <= 10; step++) {
      await act(async () => {
        card.getBoundingClientRect = () => new DOMRect(350, 420 - step, 100, 80);
        box.dispatchEvent(new Event("scroll"));
        await frame();
      });
      expect(attackStepPx(result.current.room, 30)).toBe(30);
    }
    expect(renders).toBe(drawn);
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
    const { result } = renderHook(() => useAttackRoom(ref, true, 1, 0));
    expect(result.current.room).toBe(120);
    expect(attackStepPx(result.current.room, 30)).toBe(30);

    // The row wraps: a second line appears 12 px in front. The attacker itself neither renders nor resizes.
    await act(async () => {
      permanent(1, 360, 192);
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
    expect(result.current.room).toBe(12);
    expect(attackStepPx(result.current.room, 30)).toBe(Math.floor(12 / ATTACK_SPRING_OVERSHOOT));
  });
});

describe("a lunge shaped for the room there is", () => {
  // The 2-3 power band: a 520 ms run with no hang, peak scale 1.09.
  const intent = { band: ATTACK_LUNGE_BANDS[1], direction: -1 as const, from: 0, durationMs: 520 };
  const reach = (lunge: ReturnType<typeof shapeLunge>, half: number) => Math.max(...lunge.yKeyframes.map((y, index) => -y + Math.max(0, lunge.scaleKeyframes[index] - 1) * half));

  it("takes the whole strike its band asks for when there is room", () => {
    const lunge = shapeLunge(intent, 200, 40, 30);
    expect(Math.min(...lunge.yKeyframes)).toBeCloseTo(-30 * ATTACK_LUNGE_BANDS[1].thrust, 5);
    expect(Math.max(...lunge.scaleKeyframes)).toBe(1.09);
    expect(lunge.yKeyframes.at(-1)).toBe(-30);
  });

  it("never reaches past the room, ends on the resting step and keeps the pull back and the timing", () => {
    const free = shapeLunge(intent, 200, 40, 30);
    const held = shapeLunge(intent, 8, 40, 30);
    expect(reach(held, 40)).toBeLessThanOrEqual(8 + 1e-9);
    expect(held.yKeyframes.at(-1)).toBe(-attackStepPx(8, 30));
    expect(Math.max(...held.yKeyframes)).toBe(Math.max(...free.yKeyframes));
    expect(held.times).toEqual(free.times);
    expect(held.durationMs).toBe(520);
    const none = shapeLunge(intent, 0, 40, 30);
    expect(reach(none, 40)).toBeLessThanOrEqual(0);
    expect(Math.max(...none.scaleKeyframes)).toBe(1);
  });

  it("holds every frame inside the room for a card picked again while still forward", () => {
    // The 9-power band hangs in its wind-up, which starts from where the card stands: 30 px forward.
    const forward = { ...intent, band: ATTACK_LUNGE_BANDS[3], from: -30 };
    const held = shapeLunge(forward, 3, 22, 30);
    expect(reach(held, 22)).toBeLessThanOrEqual(3 + 1e-9);
    // The pull back past the slot is not moved by it.
    const back = shapeLunge({ ...forward, from: 0 }, 3, 22, 30);
    expect(Math.max(...back.yKeyframes)).toBeCloseTo(30 * ATTACK_LUNGE_BANDS[3].windUp, 5);
  });

  it("winds a card picked again while still forward back from where the room lets it stand", () => {
    // The same run keeps both: held to the room going forward, and a full wind-up back from its bounded start, with no room too.
    for (const band of ATTACK_LUNGE_BANDS) {
      for (const room of [3, 0]) {
        const held = shapeLunge({ ...intent, band, from: -30 }, room, 22, 30);
        expect(reach(held, 22)).toBeLessThanOrEqual(room + 1e-9);
        expect(held.yKeyframes[0]).toBeCloseTo(-room, 5);
        expect(Math.max(...held.yKeyframes)).toBeCloseTo(30 * band.windUp - room, 5);
      }
    }
  });

  it("owes nothing to the shape before it: a smaller card in the same room strikes to the room again", () => {
    expect(reach(shapeLunge(intent, 35, 75, 30), 75)).toBeCloseTo(35, 5);
    expect(reach(shapeLunge(intent, 35, 22, 30), 22)).toBeCloseTo(35, 5);
  });
});

describe("attack step observers", () => {
  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
  });

  it("reads a seat once for attackers that start together", async () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    const first = permanent(1, 100, 100);
    const second = permanent(1, 300, 100);
    const neighbour = permanent(1, 500, 100);
    const read = vi.spyOn(neighbour, "getBoundingClientRect");
    const refs = [{ current: first }, { current: second }];
    const { result } = renderHook(() => refs.map((ref) => useAttackRoom(ref, true, 1, 0).room));
    expect(read).toHaveBeenCalledTimes(1);
    expect(result.current).toEqual([120, 120]);
    // The watcher's own first look, shared as well.
    await act(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("reads a seat once per change for all its attackers, and not at all while cards only slide, grow or draw chevrons", async () => {
    const box = { left: 0, top: 0, right: 800, bottom: 300 };
    area(1, box);
    const first = permanent(1, 100, 100);
    const second = permanent(1, 300, 100);
    const neighbour = permanent(1, 500, 100);
    const chevrons = document.createElement("div");
    chevrons.dataset.attackArrow = "down";
    first.append(chevrons);
    const frames = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const refs = [{ current: first }, { current: second }];
    const rooms = refs.map((ref) => renderHook(() => useAttackRoom(ref, true, 1, 0)).result);
    await act(frames);
    const read = vi.spyOn(neighbour, "getBoundingClientRect");

    await act(async () => {
      neighbour.style.transform = "translateY(9px)";
      await frames();
    });
    await act(async () => {
      neighbour.style.transform = "translateY(9px) scale(1.09)";
      await frames();
    });
    await act(async () => {
      chevrons.style.transform = "scaleY(0.8)";
      await frames();
    });
    expect(read).not.toHaveBeenCalled();

    // A scroll inside the seat moves cards toward the line: the seat is read once for both attackers.
    await act(async () => {
      neighbour.dispatchEvent(new Event("scroll"));
      await frames();
    });
    expect(read).toHaveBeenCalledTimes(1);
    read.mockClear();

    // A row changing its class is a layout change: one reading, and every attacker's room follows it.
    expect(rooms.map((room) => room.current.room)).toEqual([120, 120]);
    await act(async () => {
      area(1, { ...box, bottom: 250 });
      neighbour.className = "wrapped";
      await frames();
    });
    expect(read).toHaveBeenCalledTimes(1);
    expect(rooms.map((room) => room.current.room)).toEqual([70, 70]);

    // An uneven scale is a layout animation resizing a card: it is read.
    read.mockClear();
    await act(async () => {
      neighbour.style.transform = "scale(1.2, 0.8)";
      await frames();
    });
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("reads nothing while a swing runs: its frames are not a layout change, and one that is waits for every swing to land", async () => {
    const box = { left: 0, top: 0, right: 800, bottom: 300 };
    area(1, box);
    const swinging = permanent(1, 100, 100);
    const waiting = permanent(1, 300, 100);
    const neighbour = permanent(1, 500, 100);
    const frames = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const refs = [{ current: swinging }, { current: waiting }];
    const rooms = refs.map((ref) => renderHook(() => useAttackRoom(ref, true, 1, 0)).result);
    await act(frames);
    const read = vi.spyOn(neighbour, "getBoundingClientRect");

    swinging.setAttribute("data-slamming", "");
    await act(async () => {
      swinging.style.translate = "0px 140px";
      swinging.style.scale = "1.1";
      await frames();
    });
    expect(read).not.toHaveBeenCalled();

    // The row wraps mid-swing: the seat is read only once the swing lands, and then every attacker's room follows.
    await act(async () => {
      area(1, { ...box, bottom: 250 });
      neighbour.className = "wrapped";
      await frames();
    });
    expect(read).not.toHaveBeenCalled();
    expect(rooms.map((room) => room.current.room)).toEqual([120, 120]);

    await act(async () => {
      swinging.removeAttribute("data-slamming");
      swinging.style.translate = "";
      swinging.style.scale = "";
      await frames();
    });
    expect(read).toHaveBeenCalledTimes(1);
    expect(rooms.map((room) => room.current.room)).toEqual([70, 70]);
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

  it("aims the resting step short of the room by the first swing of the permanent spring", () => {
    expect(ATTACK_SPRING_OVERSHOOT).toBe(springPeakMultiplier(PERMANENT_SPRING));
    // Critically damped approaches from below; less damping swings further.
    expect(springPeakMultiplier({ stiffness: 300, damping: 34.6, mass: 1 })).toBeCloseTo(1, 3);
    expect(springPeakMultiplier({ stiffness: 300, damping: 35, mass: 1 })).toBe(1);
    expect(springPeakMultiplier({ stiffness: 300, damping: 10, mass: 1 })).toBeGreaterThan(ATTACK_SPRING_OVERSHOOT);
    expect(attackStepPx(12, 30)).toBe(Math.floor(12 / ATTACK_SPRING_OVERSHOOT));
    expect(attackStepPx(200, 30)).toBe(30);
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

  it("takes a neighbour that is scaled by its lunge at its own size", () => {
    area(1, { left: 0, top: 0, right: 800, bottom: 300 });
    const rear = permanent(1, 350, 100); // painted 100..180
    const ahead = permanent(1, 360, 192);
    // Scaled 1.1 about its centre (410, 232): painted 188..276, its own box still starts at 192.
    ahead.getBoundingClientRect = () => new DOMRect(355, 188, 110, 88);
    ahead.style.transform = "scale(1.1)";
    const real = window.getComputedStyle;
    const spy = vi.spyOn(window, "getComputedStyle").mockImplementation((el, pseudo) => {
      const style = real(el, pseudo);
      return el === ahead ? new Proxy(style, { get: (target, key) => (key === "transform" ? "matrix(1.1, 0, 0, 1.1, 0, 0)" : Reflect.get(target, key)) }) : style;
    });
    expect(freeAttackRoom(rear, 1)).toBeCloseTo(12, 5);
    spy.mockRestore();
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
