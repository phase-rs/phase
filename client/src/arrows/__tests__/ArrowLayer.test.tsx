import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AttackTarget, GameState, ObjectId, PlayerId } from "../../adapter/types.ts";
import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { useAnimationStore, type QueuedStep } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { objectAnchorSelectors } from "../../utils/objectAnchorSelector.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, buildStackEntry } from "../../test/factories/gameStateFactory.ts";
import { markPictured } from "../../components/board/seatActivation.ts";
import { ArrowLayer } from "../ArrowLayer.tsx";
import { ArrowPlane } from "../ArrowPlane.tsx";
import { fullBow } from "../arrowGeometry.ts";
import { targetRelations, type ArrowRelation } from "../arrowRelations.ts";

const HILL_GIANT = 100;
const SERRA_ANGEL = 101;
const JACE = 50;
const SEATS = [0, 1, 2, 3];

describe("ArrowLayer", () => {
  let boxes: Map<Element, DOMRect>;
  let frames: Map<number, FrameRequestCallback>;
  let clock: number;
  /** The page's size observers, and what each has yet to be told: an element is reported
   *  before the next paint after it is newly observed. */
  let observers: { report: () => void; due: Set<Element> }[];

  beforeEach(() => {
    boxes = new Map();
    frames = new Map();
    clock = 0;
    let id = 0;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      frames.set(++id, callback);
      return id;
    });
    observers = [];
    vi.stubGlobal("ResizeObserver", class {
      private readonly due = new Set<Element>();
      constructor(report: () => void) { observers.push({ report, due: this.due }); }
      observe(element: Element) { this.due.add(element); }
      unobserve(element: Element) { this.due.delete(element); }
      disconnect() { this.due.clear(); }
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((frame) => { frames.delete(frame); });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return boxes.get(this) ?? new DOMRect();
    });
    useGameStore.setState((state) => ({ gameMode: "local", gameSessionGeneration: state.gameSessionGeneration + 1 }));
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    useUiStore.setState({ blockerAssignments: new Map() });
  });

  afterEach(() => {
    cleanup();
    for (const element of boxes.keys()) element.remove();
    act(() => {
      useGameStore.setState({ gameState: null, waitingFor: null });
      useAnimationStore.setState({ activeStep: null, isPlaying: false });
    });
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  function place(attribute: "objectId" | "playerHud", id: number, x: number, y: number): HTMLElement {
    const element = document.createElement("div");
    element.dataset[attribute] = String(id);
    if (attribute === "objectId") element.dataset.permanentCard = String(id);
    boxes.set(element, new DOMRect(x, y, 160, attribute === "objectId" ? 120 : 40));
    document.body.append(element);
    return element;
  }

  /** One frame of the browser, 16 ms after the last. `later` is what the board does in it
   *  after the arrows were drawn. */
  function frame(later?: () => void) {
    clock += 16;
    const due = [...frames.values()];
    frames.clear();
    act(() => {
      for (const callback of due) callback(clock);
      later?.();
      for (const { report, due: told } of observers) {
        if (told.size === 0) continue;
        told.clear();
        report();
      }
    });
  }

  function settle() {
    for (let count = 0; count < 80 && frames.size > 0; count++) frame();
    expect(frames.size, "the layer sleeps once nothing moves").toBe(0);
  }

  /** Covers the seat these cards are in with its still picture, as `useFitSeatZoom` does.
   *  The picture stays; the cards are laid out under it. */
  function cover(...cards: HTMLElement[]) {
    const seat = document.createElement("div");
    const content = seat.appendChild(document.createElement("div"));
    content.append(...cards);
    const picture = document.createElement("div");
    picture.setAttribute("data-seat-hold", "");
    const copy = content.cloneNode(true) as HTMLElement;
    picture.append(copy);
    markPictured(copy, content);
    const copies = copy.querySelectorAll<HTMLElement>("*");
    content.querySelectorAll<HTMLElement>("*").forEach((live, i) => {
      markPictured(copies[i], live);
      for (const name of Object.keys(copies[i].dataset)) delete copies[i].dataset[name];
      if (boxes.has(live)) boxes.set(copies[i], boxes.get(live)!);
    });
    seat.append(picture);
    content.setAttribute("data-seat-held", "");
    document.body.append(seat);
    boxes.set(seat, new DOMRect());
    return {
      content,
      /** A press on the picture gives the seat back its layout; the picture stays until the press is done. */
      press() { content.removeAttribute("data-seat-held"); },
      uncover() {
        picture.remove();
        content.removeAttribute("data-seat-held");
      },
    };
  }

  /** The outlines of what lines turn see-through over. */
  const cleared = () => (document.querySelectorAll("mask path")[1].getAttribute("d") ?? "").split("Z").filter(Boolean).map((path) => {
    const at = path.match(/-?[\d.]+/g)!.map(Number);
    const [xs, ys] = [at.filter((_, i) => i % 2 === 0), at.filter((_, i) => i % 2 === 1)];
    return { left: Math.min(...xs), right: Math.max(...xs), top: Math.min(...ys), bottom: Math.max(...ys) };
  });

  /** Lets the page tell the layer that something moved. */
  const moved = () => act(() => { window.dispatchEvent(new Event("resize")); });

  function game(attacks: Record<ObjectId, AttackTarget>, extra: { blocks?: [ObjectId, ObjectId][]; done?: boolean; seats?: PlayerId[] } = {}): GameState {
    return buildGameState({
      players: buildPlayers(extra.seats ?? SEATS),
      seat_order: extra.seats ?? SEATS,
      objects: buildObjectMap(
        buildGameObject({ name: "Hill Giant", id: HILL_GIANT, controller: 0 }),
        buildGameObject({ name: "Serra Angel", id: SERRA_ANGEL, controller: 0 }),
        buildGameObject({ name: "Grizzly Bears", id: 20, controller: 1 }),
        buildGameObject({ name: "Jace Beleren", id: JACE, controller: 2 }),
      ),
      derived: { attack_targets: attacks, blocker_assignment_pairs: extra.blocks ?? [] },
      combat: {
        attackers: Object.entries(attacks).map(([id, target]) => ({
          object_id: Number(id), defending_player: target.type === "Player" ? target.data : 2, attack_target: target,
        })),
        blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [], pending_blocker_declaration_events: [],
        damage_assignments: {}, first_strike_done: false, damage_step_index: null, pending_damage: [],
        regular_damage_done: extra.done ?? false,
      },
    });
  }

  const show = (gameState: GameState) => act(() => {
    useGameStore.setState({ gameState, waitingFor: { type: "Priority", data: { player: 0 } } });
  });
  const arrow = (key: string) => document.querySelector<SVGGElement>(`[data-arrow-key="${key}"]`);
  const strength = (key: string) => Number(arrow(key)?.getAttribute("opacity"));
  const start = (key: string) => {
    const [x, y] = arrow(key)!.querySelector("[data-arrow-line]")!.getAttribute("d")!.match(/-?[\d.]+/g)!.map(Number);
    return { x, y };
  };
  const tip = (key: string) => {
    const [x, y] = arrow(key)!.querySelector("[data-arrow-head]")!.getAttribute("transform")!.match(/-?[\d.]+/g)!.map(Number);
    return { x, y };
  };
  const bend = (key: string) => {
    const [x0, y0, x1, y1, x2, y2] = arrow(key)!.querySelectorAll("path")[1].getAttribute("d")!.match(/-?[\d.]+/g)!.map(Number);
    return ((x2 - x0) * (y1 - y0) - (y2 - y0) * (x1 - x0)) / Math.hypot(x2 - x0, y2 - y0) ** 2;
  };
  const inside = ({ x, y }: { x: number; y: number }, box: DOMRect) =>
    x >= box.left && x <= box.right && y >= box.top && y <= box.bottom;

  const ON_SEAT_1: AttackTarget = { type: "Player", data: 1 };
  const ON_SEAT_2: AttackTarget = { type: "Player", data: 2 };
  const ON_JACE: AttackTarget = { type: "Planeswalker", data: JACE };

  function twoAttackers() {
    const giant = place("objectId", HILL_GIANT, 200, 500);
    const angel = place("objectId", SERRA_ANGEL, 500, 500);
    const seat1 = place("playerHud", 1, 100, 20);
    const seat2 = place("playerHud", 2, 600, 20);
    const jace = place("objectId", JACE, 800, 150);
    render(<ArrowLayer />);
    return { giant, angel, seat1, seat2, jace };
  }

  it("sits on a level below every dialog", () => {
    twoAttackers();
    const levels = Array.from(document.querySelector("[data-arrow-overlay]")!.classList)
      .flatMap((name) => /^z-\[?(\d+)\]?$/.exec(name)?.[1] ?? []).map(Number);
    expect(levels).toHaveLength(1);
    for (const dialog of ["dialogHost", "modal", "floatingOverlay", "nestedDialog"] as const) {
      expect(levels[0], dialog).toBeLessThan(Number(/\d+/.exec(GAME_Z_LAYER[dialog])![0]));
    }
  });

  it("asks for no frames while there is no arrow", () => {
    twoAttackers();
    moved();
    expect(frames.size).toBe(0);
  });

  it("starts on the card and ends on the target in every frame while both move", () => {
    const { giant, jace } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_JACE }));
    frame();
    const element = arrow("100->o50");
    for (let step = 0; step < 30; step++) {
      boxes.set(giant, new DOMRect(200 + step * 25, 500 - step * 4, 160, 120));
      boxes.set(jace, new DOMRect(800 - step * 9, 150, 160 + step, 120 + step));
      moved();
      frame();
      expect(inside(start("100->o50"), boxes.get(giant)!), `start, step ${step}`).toBe(true);
      // The head travels out along the line for the first 260 ms.
      if (step > 17) expect(inside(tip("100->o50"), boxes.get(jace)!), `tip, step ${step}`).toBe(true);
    }
    expect(arrow("100->o50")).toBe(element);
    settle();
    expect(strength("100->o50")).toBe(1);
  });

  it("shows the whole line at once and only sends the head out along it", () => {
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    frame();
    frame();
    expect(tip("100->p1").y, "the head has just left").toBeGreaterThan(300);
    const faint = arrow("100->p1")!.querySelectorAll("path")[1];
    expect(faint.getAttribute("visibility")).toBe("inherit");
    settle();
    expect(faint.getAttribute("visibility")).toBe("hidden");
    expect(tip("100->p1").y).toBeLessThan(80);
  });

  it("doesn't go on pointing at the old target while the new one shows nowhere", () => {
    const { seat2 } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const old = tip("100->p1");
    seat2.remove();
    show(game({ [HILL_GIANT]: ON_SEAT_2 }));
    frame();
    expect(strength("100->p2")).toBe(0);

    place("playerHud", 2, 900, 20);
    moved();
    settle();
    expect(strength("100->p2")).toBe(1);
    expect(tip("100->p2")).not.toEqual(old);
    expect(tip("100->p2").x).toBeGreaterThan(900);
  });

  it("keeps an arrow's curve while others come and go, and through a new target", () => {
    twoAttackers();
    const host = place("objectId", 20, 150, 260);
    const name = host.appendChild(document.createElement("span"));
    name.dataset.cardLabel = "";
    boxes.set(name, new DOMRect(205, 305, 50, 14));
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const alone = bend("100->p1");
    expect(Math.abs(alone)).toBeGreaterThan(0.1);
    // Another name on the curved line would change the bow if it were chosen again.
    const other = place("objectId", 21, 187, 244);
    const otherName = other.appendChild(document.createElement("span"));
    otherName.dataset.cardLabel = "";
    boxes.set(otherName, new DOMRect(242, 297, 50, 14));
    const blockers = Array.from({ length: 8 }, (_, index) => {
      place("objectId", 40 + index, 40 + index * 100, 250);
      return 40 + index;
    });
    show(game({ [HILL_GIANT]: ON_SEAT_1 }, { blocks: blockers.map((id) => [id, HILL_GIANT]) }));
    moved();
    for (let count = 0; count < 20; count++) {
      frame();
      expect(bend("100->p1"), `frame ${count}`).toBeCloseTo(alone, 2);
    }
    other.remove();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    moved();
    settle();
    expect(bend("100->p1")).toBeCloseTo(alone, 2);
    show(game({ [HILL_GIANT]: ON_JACE }));
    settle();
    expect(bend("100->o50")).toBeCloseTo(alone, 2);
  });

  it("doesn't go on pointing at the old target while the new one's seat is held", () => {
    const { jace } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const seen = boxes.get(jace)!;
    const { uncover } = cover(jace);
    boxes.set(jace, new DOMRect(1000, 400, 80, 60));
    show(game({ [HILL_GIANT]: ON_JACE }));
    settle();
    expect(inside(tip("100->o50"), seen), "it ends on the Jace that shows").toBe(true);
    uncover();
    moved();
    settle();
    expect(inside(tip("100->o50"), boxes.get(jace)!)).toBe(true);
  });

  it("glides round the plate to another edge as its card passes the corner", () => {
    const { giant } = twoAttackers();
    boxes.set(giant, new DOMRect(900, 0, 160, 80));
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    let before = tip("100->p1");
    const plate = boxes.get(document.querySelector<HTMLElement>('[data-player-hud="1"]')!)!;
    expect(before.x).toBeGreaterThan(plate.right);
    boxes.set(giant, new DOMRect(900, 60, 160, 80));
    for (let count = 0; count < 25; count++) {
      moved();
      frame();
      const now = tip("100->p1");
      expect(Math.hypot(now.x - before.x, now.y - before.y), `frame ${count}`).toBeLessThan(plate.width / 3);
      expect(inside(now, plate), `frame ${count}`).toBe(false);
      before = now;
    }
    expect(before.y).toBeGreaterThan(plate.bottom);
    expect(before.x).toBeLessThan(plate.right);
  });

  it("turns the same arrow to the attack's new target", () => {
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const element = arrow("100->p1");
    const before = tip("100->p1");
    show(game({ [HILL_GIANT]: ON_JACE }));
    frame();
    expect(document.querySelectorAll("[data-arrow-key]")).toHaveLength(1);
    expect(arrow("100->o50")).toBe(element);
    expect(strength("100->o50")).toBe(1);
    expect(Math.abs(tip("100->o50").x - before.x), "it glides, it doesn't jump").toBeLessThan(200);
    settle();
    expect(tip("100->o50").x).toBeGreaterThan(800);
  });

  it("keeps a chosen block's arrow through its confirmation", () => {
    const { giant } = twoAttackers();
    place("objectId", 20, 250, 200);
    show(game({}));
    act(() => { useUiStore.setState({ blockerAssignments: new Map([[20, new Set([HILL_GIANT])]]) }); });
    settle();
    const element = arrow("20:100");
    expect(inside(tip("20:100"), boxes.get(giant)!)).toBe(true);
    show(game({}, { blocks: [[20, HILL_GIANT]] }));
    act(() => { useUiStore.setState({ blockerAssignments: new Map() }); });
    settle();
    expect(arrow("20:100")).toBe(element);
    expect(strength("20:100")).toBe(1);
  });

  it("glides to the seat's plate when the card leaves the screen, as the same arrow", () => {
    const { jace, seat2 } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_JACE }));
    settle();
    const element = arrow("100->o50");
    boxes.set(jace, new DOMRect());
    moved();
    frame();
    expect(tip("100->o50").x, "still near the card").toBeGreaterThan(780);
    settle();
    expect(arrow("100->o50")).toBe(element);
    const plate = boxes.get(seat2)!;
    expect(tip("100->o50").x).toBeGreaterThanOrEqual(plate.left);
    expect(tip("100->o50").x).toBeLessThanOrEqual(plate.right);
    expect(tip("100->o50").y).toBeCloseTo(plate.bottom, -1);
  });

  it("holds its place while a card is briefly gone, and fades when it stays gone", () => {
    const { giant, seat1 } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const at = start("100->p1");
    giant.remove();
    moved();
    for (let count = 0; count < 10; count++) frame();
    expect(strength("100->p1")).toBe(1);
    expect(start("100->p1")).toEqual(at);
    document.body.append(giant);
    moved();
    settle();
    expect(strength("100->p1")).toBe(1);
    seat1.remove();
    moved();
    settle();
    expect(strength("100->p1")).toBe(0);
  });

  it("sets the tips of two attacks on one plate, and two blocks into one pile, side by side", () => {
    twoAttackers();
    const pile = place("objectId", 30, 600, 300);
    pile.dataset.groupedIds = "30 31";
    place("objectId", 20, 500, 200);
    place("objectId", 21, 900, 200);
    show(game({ [HILL_GIANT]: ON_SEAT_1, [SERRA_ANGEL]: ON_SEAT_1 }, { blocks: [[20, 30], [21, 31]] }));
    settle();
    expect(tip("101->p1").x - tip("100->p1").x).toBeGreaterThanOrEqual(12);
    expect(Math.hypot(tip("21:31").x - tip("20:30").x, tip("21:31").y - tip("20:30").y)).toBeGreaterThanOrEqual(12);
    // Each comes from a card of its own, so none is made to fan out.
    for (const key of ["100->p1", "101->p1"]) expect(bend(key), key).toBeCloseTo(0, 5);
  });

  it("lines up blocks from below and from beside in one row, so they don't cross at the tip", () => {
    twoAttackers();
    const attacker = place("objectId", 30, 300, 100);
    place("objectId", 20, 840, 180);
    show(game({}, { blocks: [[20, 30]] }));
    settle();
    const alone = tip("20:30");
    place("objectId", 21, 420, 460);
    show(game({}, { blocks: [[20, 30], [21, 30]] }));
    frame();
    frame();
    expect(Math.hypot(tip("20:30").x - alone.x, tip("20:30").y - alone.y), "it glides aside").toBeLessThan(12);
    settle();
    expect(tip("21:30").y).toBe(tip("20:30").y);
    expect(tip("20:30").x - tip("21:30").x).toBeGreaterThanOrEqual(12);
    expect(inside(tip("20:30"), boxes.get(attacker)!)).toBe(true);
  });

  it("is on its card in the very frame that the board moves it, also after the layer has drawn", () => {
    twoAttackers();
    const bears = place("objectId", 20, 250, 200);
    show(game({}, { blocks: [[20, HILL_GIANT]] }));
    settle();
    moved();
    for (const x of [700, 640]) {
      frame(() => { boxes.set(bears, new DOMRect(x, 90, 80, 60)); });
      expect(inside(start("20:100"), boxes.get(bears)!), `at ${x}`).toBe(true);
    }
    settle();
  });

  it("is on the new card in the very frame that takes the place of the old one", () => {
    twoAttackers();
    const bears = place("objectId", 20, 250, 200);
    show(game({}, { blocks: [[20, HILL_GIANT]] }));
    settle();
    moved();
    let again = bears;
    frame(() => {
      bears.remove();
      again = place("objectId", 20, 700, 90);
    });
    expect(inside(start("20:100"), boxes.get(again)!)).toBe(true);
  });

  it("stays on its card while it fades, also when the board moves the card after the draw", () => {
    twoAttackers();
    const bears = place("objectId", 20, 250, 200);
    show(game({}, { blocks: [[20, HILL_GIANT]] }));
    settle();
    show(game({}));
    frame();
    frame(() => { boxes.set(bears, new DOMRect(700, 90, 80, 60)); });
    expect(strength("20:100")).toBeGreaterThan(0);
    expect(strength("20:100")).toBeLessThan(1);
    expect(inside(start("20:100"), boxes.get(bears)!)).toBe(true);
  });

  it("follows a life total that moves inside its plate in the same frame", () => {
    const { seat1 } = twoAttackers();
    const life = document.createElement("span");
    life.dataset.lifeTotal = "1";
    seat1.append(life);
    boxes.set(life, new DOMRect(110, 25, 20, 20));
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const before = tip("100->p1").x;
    moved();
    frame(() => { boxes.set(life, new DOMRect(200, 25, 20, 20)); });
    expect(tip("100->p1").x - before).toBeCloseTo(90, 0);
  });

  it.each([["left", 60], ["right", 800]] as const)("is level with a life total in a tab's upper row when it comes from another tab on its %s", (edge, x) => {
    const target = place("playerHud", 2, 400, 20);
    const life = document.createElement("span");
    life.dataset.lifeTotal = "2";
    target.append(life);
    boxes.set(life, new DOMRect(500, 22, 20, 12));
    place("playerHud", 0, x, 20);
    render(<ArrowLayer />);
    show(game({ [HILL_GIANT]: ON_SEAT_2 }));
    settle();
    const at = tip("100->p2");
    expect(at.y).toBeCloseTo(28);
    if (edge === "left") expect(at.x).toBeLessThan(400);
    else expect(at.x).toBeGreaterThan(560);
    // The number moves down inside the tab, and nothing else does.
    moved();
    frame(() => { boxes.set(life, new DOMRect(500, 40, 20, 12)); });
    expect(tip("100->p2").y).toBeCloseTo(46);
  });

  it("doesn't jump across the card when a blocker beside it passes its middle", () => {
    twoAttackers();
    place("objectId", 30, 300, 200);
    const beside = place("objectId", 20, 840, 199);
    place("objectId", 21, 420, 560);
    show(game({}, { blocks: [[20, 30], [21, 30]] }));
    settle();
    const before = tip("20:30").y;
    boxes.set(beside, new DOMRect(840, 201, 160, 120));
    moved();
    settle();
    expect(Math.abs(tip("20:30").y - before)).toBeLessThan(1);
    expect(tip("21:30").y).toBe(tip("20:30").y);
  });

  it.each([
    ["grows", new DOMRect(200, 150, 200, 150)],
    ["shrinks", new DOMRect(240, 180, 80, 60)],
  ])("stays on a card that the board moves from beside it to above it, also if it %s", (_, there) => {
    twoAttackers();
    const attacker = place("objectId", 30, 800, 150);
    place("objectId", 20, 200, 500);
    show(game({}, { blocks: [[20, 30]] }));
    settle();
    moved();
    frame(() => { boxes.set(attacker, there); });
    expect(inside(tip("20:30"), there), "in the frame of the move").toBe(true);
    for (let count = 0; count < 20; count++) {
      moved();
      frame();
      expect(inside(tip("20:30"), there), `frame ${count}`).toBe(true);
    }
    expect(tip("20:30").y).toBeGreaterThan(there.y + there.height / 2);
  });

  it("stays on that card also while the board goes on shrinking it, down to its edge", () => {
    twoAttackers();
    const attacker = place("objectId", 30, 800, 150);
    place("objectId", 20, 200, 500);
    show(game({}, { blocks: [[20, 30]] }));
    settle();
    moved();
    frame(() => { boxes.set(attacker, new DOMRect(200, 150, 100, 120)); });
    for (const height of [90, 40, 12, 2, 0, 0, 0]) {
      const there = new DOMRect(200, 150, 100, height);
      moved();
      frame(() => { boxes.set(attacker, there); });
      const { x, y } = tip("20:30");
      expect(x, `across at height ${height}`).toBeGreaterThanOrEqual(there.left - 0.1);
      expect(x, `across at height ${height}`).toBeLessThanOrEqual(there.right + 0.1);
      expect(y, `up at height ${height}`).toBeGreaterThanOrEqual(there.top - 0.1);
      expect(y, `down at height ${height}`).toBeLessThanOrEqual(there.bottom + 0.1);
    }
  });

  it("is the right size at once after an undo from a crowded board", () => {
    twoAttackers();
    const blockers = Array.from({ length: 9 }, (_, index) => {
      place("objectId", 40 + index, 40 + index * 100, 250);
      return 40 + index;
    });
    const width = (key: string) => Number(arrow(key)!.querySelector("[data-arrow-line]")!.getAttribute("stroke-width"));
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const alone = width("100->p1");
    show(game({ [HILL_GIANT]: ON_SEAT_1 }, { blocks: blockers.map((id) => [id, HILL_GIANT]) }));
    settle();
    expect(width("100->p1")).toBeLessThan(alone);
    act(() => {
      useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1, gameState: game({ [HILL_GIANT]: ON_SEAT_1 }) }));
    });
    frame();
    expect(width("100->p1")).toBe(alone);
  });

  it("stands two blocks from opposite sides in one column", () => {
    twoAttackers();
    place("objectId", 30, 500, 200);
    place("objectId", 20, 60, 210);
    place("objectId", 21, 900, 190);
    show(game({}, { blocks: [[20, 30], [21, 30]] }));
    settle();
    expect(tip("20:30").x).toBe(tip("21:30").x);
    expect(Math.abs(tip("20:30").y - tip("21:30").y)).toBeGreaterThanOrEqual(12);
  });

  it("ends in the middle once its neighbour has left, however fast the animations are", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0.2 });
    twoAttackers();
    const attacker = place("objectId", 30, 500, 100);
    place("objectId", 20, 300, 400);
    place("objectId", 21, 700, 400);
    show(game({}, { blocks: [[20, 30], [21, 30]] }));
    settle();
    show(game({}, { blocks: [[20, 30]] }));
    settle();
    const { left, width } = boxes.get(attacker)!;
    expect(Math.abs(tip("20:30").x - (left + width / 2))).toBeLessThan(0.5);
  });

  it("leaves once, without a trace", () => {
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1, [SERRA_ANGEL]: ON_SEAT_2 }));
    settle();
    const kept = arrow("100->p1");
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    frame();
    frame();
    expect(strength("101->p2")).toBeLessThan(1);
    settle();
    expect(arrow("101->p2")).toBeNull();
    expect(arrow("100->p1")).toBe(kept);
  });

  const strike = {
    duration: 900, snapshotSeq: 1, runId: 1,
    effects: [{ duration: 900, event: { type: "DamageDealt", data: { source_id: HILL_GIANT, target: { Player: 1 }, amount: 3, is_combat: true } } }],
  } as unknown as QueuedStep;

  it("makes way for combat damage and returns if the combat goes on", () => {
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const element = arrow("100->p1");
    act(() => { useAnimationStore.setState({ activeStep: strike, isPlaying: true }); });
    for (let count = 0; count < 20; count++) frame();
    expect(strength("100->p1")).toBe(0);
    act(() => { useAnimationStore.setState({ activeStep: null, isPlaying: false }); });
    settle();
    expect(arrow("100->p1")).toBe(element);
    expect(strength("100->p1")).toBe(1);
    show(game({ [HILL_GIANT]: ON_SEAT_1 }, { done: true }));
    settle();
    expect(strength("100->p1"), "all damage is dealt").toBe(0);
  });

  it("stays away until the striking card is back, however long after its step that is", () => {
    const { giant } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    giant.dataset.slamming = "";
    act(() => { useAnimationStore.setState({ activeStep: strike, isPlaying: true }); });
    for (let count = 0; count < 20; count++) frame();
    act(() => { useAnimationStore.setState({ activeStep: null, isPlaying: false }); });
    for (let count = 0; count < 120; count++) frame();
    expect(strength("100->p1")).toBe(0);
    delete giant.dataset.slamming;
    settle();
    expect(strength("100->p1")).toBe(1);
  });

  it("returns at once when the player skips the strike, whatever plays next", () => {
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    act(() => { useAnimationStore.setState({ activeStep: strike, isPlaying: true }); });
    for (let count = 0; count < 20; count++) frame();
    expect(strength("100->p1")).toBe(0);
    act(() => {
      useAnimationStore.setState((state) => ({
        activeStep: { ...strike, effects: [], runId: 2 },
        presentationCancellationGeneration: state.presentationCancellationGeneration + 1,
      }));
    });
    for (let count = 0; count < 12; count++) frame();
    expect(strength("100->p1")).toBe(1);
  });

  it("makes way for damage shown as one flurry", () => {
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    const event = { type: "GroupedDamageFlurry" as const, data: { player_id: 1, source_ids: [HILL_GIANT], total_damage: 12, hit_count: 12 } };
    act(() => { useAnimationStore.setState({ activeStep: { ...strike, effects: [{ duration: 900, event }] }, isPlaying: true }); });
    for (let count = 0; count < 20; count++) frame();
    expect(strength("100->p1")).toBe(0);
  });

  it("moves with a card that is built anew, without trailing behind", () => {
    const { giant, jace } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_JACE }));
    settle();
    const element = arrow("100->o50");
    giant.remove();
    jace.remove();
    const giantAgain = place("objectId", HILL_GIANT, 700, 520);
    const jaceAgain = place("objectId", JACE, 150, 120);
    moved();
    frame();
    expect(arrow("100->o50")).toBe(element);
    expect(inside(start("100->o50"), boxes.get(giantAgain)!)).toBe(true);
    expect(inside(tip("100->o50"), boxes.get(jaceAgain)!)).toBe(true);
  });

  it("keeps every tip and tail on its card while the others leave", () => {
    twoAttackers();
    const pile = place("objectId", 30, 600, 300);
    const blockers = Array.from({ length: 9 }, (_, index) => {
      const card = place("objectId", 40 + index, 100 + index * 90, 40);
      return { id: 40 + index, card };
    });
    show(game({}, { blocks: blockers.map(({ id }) => [id, 30]) }));
    settle();
    show(game({}, { blocks: [[48, 30]] }));
    for (let count = 0; count < 60; count++) {
      moved();
      frame();
      expect(inside(tip("48:30"), boxes.get(pile)!), `frame ${count}`).toBe(true);
    }
  });

  it("stays with what the player sees while a seat finds its size under its still picture", () => {
    const { giant } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_JACE }));
    settle();
    const seen = start("100->o50");
    const { content, uncover } = cover(giant);
    boxes.set(giant, new DOMRect(400, 700, 320, 240));
    moved();
    frame();
    expect(start("100->o50")).toEqual(seen);
    giant.remove();
    const again = place("objectId", HILL_GIANT, 430, 700);
    content.append(again);
    moved();
    frame();
    expect(start("100->o50"), "the row was built anew").toEqual(seen);
    uncover();
    moved();
    frame();
    expect(inside(start("100->o50"), boxes.get(again)!)).toBe(true);
  });

  it("starts on the card that shows when an attack is declared under a still picture, and stays there", async () => {
    const { giant } = twoAttackers();
    place("playerHud", 0, 900, 700);
    const shown = boxes.get(giant)!;
    const { uncover } = cover(giant);
    boxes.set(giant, new DOMRect(900, 300, 320, 240));
    show(game({ [HILL_GIANT]: ON_JACE }));
    frame();
    expect(inside(start("100->o50"), shown), "the first line drawn starts on the card shown").toBe(true);
    settle();
    const seen = start("100->o50");
    expect(inside(seen, shown)).toBe(true);
    boxes.set(giant, shown);
    uncover();
    await act(async () => {});
    expect(start("100->o50")).toEqual(seen);
    settle();
    expect(start("100->o50")).toEqual(seen);
  });

  it("stays on the card that shows from a press on the still picture until that is gone", async () => {
    const { giant } = twoAttackers();
    const shown = boxes.get(giant)!;
    show(game({ [HILL_GIANT]: ON_JACE }));
    settle();
    const { press, uncover } = cover(giant);
    // The row is still on its way back.
    boxes.set(giant, new DOMRect(900, 300, 160, 120));
    press();
    await act(async () => {});
    moved();
    settle();
    expect(inside(start("100->o50"), shown)).toBe(true);
    uncover();
    await act(async () => {});
    expect(inside(start("100->o50"), boxes.get(giant)!), "no frame passes in between").toBe(true);
    settle();
  });

  it("waits for a creature that came under a still picture rather than start at its player's plate", () => {
    const { giant, angel } = twoAttackers();
    place("playerHud", 0, 900, 700);
    giant.remove();
    const { content, uncover } = cover(angel);
    content.append(giant);
    show(game({ [HILL_GIANT]: ON_JACE }));
    settle();
    expect(strength("100->o50")).toBe(0);
    uncover();
    moved();
    settle();
    expect(strength("100->o50")).toBe(1);
    expect(inside(start("100->o50"), boxes.get(giant)!)).toBe(true);
  });

  it("is on its card before the next frame when the still picture comes away", async () => {
    const { giant } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_JACE }));
    settle();
    const { uncover } = cover(giant);
    boxes.set(giant, new DOMRect(1000, 700, 160, 120));
    moved();
    settle();
    expect(inside(start("100->o50"), boxes.get(giant)!)).toBe(false);
    uncover();
    await act(async () => {});
    expect(inside(start("100->o50"), boxes.get(giant)!)).toBe(true);
    settle();
  });

  describe("a spell's arrow, while its target's seat is under a still picture", () => {
    const BOLT = 7;

    function boltAtAngel(panel?: DOMRect) {
      const row = document.createElement("div");
      row.dataset.stackEntry = String(BOLT);
      boxes.set(row, new DOMRect(1000, 100, 160, 40));
      document.body.append(row);
      if (panel) {
        const element = document.createElement("div");
        element.dataset.stackPanel = "";
        boxes.set(element, panel);
        document.body.append(element);
      }
      const angel = place("objectId", SERRA_ANGEL, 500, 500);
      place("playerHud", 0, 200, 700);
      const relations = targetRelations([buildStackEntry({ id: BOLT, source_id: BOLT })], {
        details: { [BOLT]: { source_name: "Lightning Bolt", kind_label: "Spell", targets: [{ target: { Object: SERRA_ANGEL }, label: "Serra Angel" }] } },
        objects: buildObjectMap(buildGameObject({ name: "Serra Angel", id: SERRA_ANGEL, controller: 0, zone: "Battlefield" })),
        activeEntryId: BOLT, held: new Set(), representatives: new Map(),
      });
      return {
        angel,
        cast: () => render(
          <ArrowPlane level="z-10" cover="[data-stack-panel]" relations={relations} focus={null} striking={false} run={null} damageDone={false} />,
        ),
      };
    }

    it("ends on the card that shows, and on the real one before the next frame when the picture comes away", async () => {
      const { angel, cast } = boltAtAngel();
      const shown = boxes.get(angel)!;
      const { uncover } = cover(angel);
      const laidOut = new DOMRect(700, 300, 320, 240);
      boxes.set(angel, laidOut);
      cast();
      settle();
      expect(strength("7-0")).toBe(1);
      expect(inside(tip("7-0"), shown)).toBe(true);
      uncover();
      await act(async () => {});
      expect(inside(tip("7-0"), laidOut)).toBe(true);
      settle();
    });

    it("waits for a target that came under the picture rather than end at its player's plate", () => {
      const { angel, cast } = boltAtAngel();
      angel.remove();
      const { content, uncover } = cover(place("objectId", HILL_GIANT, 200, 500));
      content.append(angel);
      cast();
      settle();
      expect(strength("7-0")).toBe(0);
      uncover();
      moved();
      settle();
      expect(strength("7-0")).toBe(1);
      expect(inside(tip("7-0"), boxes.get(angel)!)).toBe(true);
    });

    it("ends on the part of that card which the stack panel leaves in view", () => {
      const { angel, cast } = boltAtAngel(new DOMRect(560, 0, 700, 900));
      const { uncover } = cover(angel);
      boxes.set(angel, new DOMRect(20, 40, 160, 120));
      cast();
      settle();
      expect(inside(tip("7-0"), new DOMRect(500, 500, 60, 120))).toBe(true);
      uncover();
    });
  });

  describe("a spell's arrow", () => {
    const SPELL = 7;
    const TARGET = 101;
    const OTHER = 8;
    const OTHER_TARGET = 200;

    function spell(targetX = 500, ...others: (number | null)[]) {
      const panel = document.body.appendChild(document.createElement("div"));
      panel.dataset.stackPanel = "";
      boxes.set(panel, new DOMRect(500, 80, 160, 220));
      const row = panel.appendChild(document.createElement("div"));
      row.dataset.stackEntry = String(SPELL);
      boxes.set(row, new DOMRect(500, 100, 160, 40));
      const targets = [targetX, ...others].map((x, index) => {
        // A target without a place has nothing on the page, like a card in a graveyard that isn't shown.
        if (x !== null) place("objectId", TARGET + index, x, 500);
        return { target: { Object: TARGET + index }, label: "Test Target" };
      });
      const relations = targetRelations([buildStackEntry({ id: SPELL, source_id: SPELL })], {
        details: { [SPELL]: { source_name: "Test Spell", kind_label: "Spell", targets } },
        objects: buildObjectMap(buildGameObject({ name: "Test Target", id: TARGET, controller: 0, zone: "Battlefield" })),
        activeEntryId: SPELL, held: new Set(), representatives: new Map(),
      });
      render(<ArrowPlane level="z-10" cover="[data-stack-panel]" relations={relations} focus={null} striking={false} run={null} damageDone={false} />);
    }

    it("fans out when one spell has two targets in a row", () => {
      spell(300, 100);
      settle();
      const halfway = (key: string) => {
        const line = arrow(key)!.querySelector("[data-arrow-line]")!.getAttribute("d")!.match(/-?[\d.]+/g)!.map(Number);
        return { x: 0.25 * line[0] + 0.5 * line[2] + 0.25 * line[4], y: 0.25 * line[1] + 0.5 * line[3] + 0.25 * line[5] };
      };
      for (const key of ["7-0", "7-1"]) expect(Math.abs(bend(key))).toBeGreaterThan(0.02);
      const [near, far] = [halfway("7-0"), halfway("7-1")];
      expect(Math.hypot(near.x - far.x, near.y - far.y)).toBeGreaterThan(30);
    });

    it.each([[[100, 700]], [[100, 700, 900]]])("fans every arrow of a spell with more targets (%j more)", (others) => {
      spell(300, ...others);
      settle();
      for (let i = 0; i <= others.length; i++) expect(Math.abs(bend(`7-${i}`)), `arrow ${i}`).toBeGreaterThan(0.02);
    });

    it("is straight when the spell's other target has nothing on the page", () => {
      spell(500, null);
      settle();
      expect(bend("7-0")).toBeCloseTo(0, 5);
    });

    // Every state the other arrow of a spell can be in when a new one appears: only an arrow
    // that is gone itself doesn't count. Hidden with all the others, it shows again with them.
    describe("fans a new arrow out for the spell's other arrow", () => {
      type Shown = { striking?: boolean; damageDone?: boolean; focus?: boolean; dropped?: boolean; waiting?: boolean };

      /** One spell with two targets, far apart, and between them the arrow of a second spell,
       *  so that straight arrows never cross. */
      function twoTargets() {
        const panel = document.body.appendChild(document.createElement("div"));
        panel.dataset.stackPanel = "";
        boxes.set(panel, new DOMRect(500, 80, 160, 220));
        const row = panel.appendChild(document.createElement("div"));
        row.dataset.stackEntry = String(SPELL);
        boxes.set(row, new DOMRect(500, 100, 160, 40));
        const other = panel.appendChild(document.createElement("div"));
        other.dataset.stackEntry = String(OTHER);
        boxes.set(other, new DOMRect(500, 150, 160, 40));
        place("objectId", OTHER_TARGET, 500, 500);
        const relations = [[SPELL, TARGET, TARGET + 1], [OTHER, OTHER_TARGET]].flatMap(([spell, ...ids]) =>
          targetRelations([buildStackEntry({ id: spell, source_id: spell })], {
            details: { [spell]: { source_name: "Test Spell", kind_label: "Spell", targets: ids.map((id) => ({ target: { Object: id }, label: "Test Target" })) } },
            objects: buildObjectMap(buildGameObject({ name: "Test Target", id: TARGET, controller: 0, zone: "Battlefield" })),
            activeEntryId: spell, held: new Set(), representatives: new Map(),
          }));
        const plane = ({ striking = false, damageDone = false, focus, dropped, waiting = false }: Shown) => (
          <ArrowPlane level="z-10" cover="[data-stack-panel]" striking={striking} run={null} damageDone={damageDone}
            focus={focus ? { kind: "object", id: String(OTHER_TARGET) } : null}
            relations={relations.filter(({ key }) => !dropped || key !== "7-0").map((relation) => ({ ...relation, waiting }))} />
        );
        const view = render(plane({}));
        const cards: HTMLElement[] = [];
        return {
          show: (shown: Shown) => view.rerender(plane(shown)),
          place: (i: number) => { cards[i] = place("objectId", TARGET + i, i === 0 ? 100 : 900, 500); moved(); },
          remove: (i: number) => { cards[i].remove(); moved(); },
          back: (i: number) => { document.body.append(cards[i]); moved(); },
        };
      }
      const frames5 = () => { for (let i = 0; i < 5; i++) frame(); };
      const frames30 = () => { for (let i = 0; i < 30; i++) frame(); };
      /** Dimmed first, the spell's arrow has faded away while the other spell's still fades. */
      const hidden = (stage: ReturnType<typeof twoTargets>, shown: { striking?: boolean; damageDone?: boolean }) => {
        stage.place(0);
        stage.show({ focus: true });
        settle();
        stage.show({ focus: true, ...shown });
        frames5();
        expect(strength("7-0"), "the spell's arrow is not to be seen").toBe(0);
        expect(strength("8-0"), "the arrows are still being drawn").toBeGreaterThan(0);
      };

      it.each<[state: string, fanned: boolean, arrange: (stage: ReturnType<typeof twoTargets>) => void]>([
        ["born with it", true, (stage) => { stage.place(0); }],
        ["shown", true, (stage) => { stage.place(0); settle(); }],
        ["never on the page", false, () => { settle(); }],
        ["lost for less than a quarter second", true, (stage) => { stage.place(0); settle(); stage.remove(0); frames5(); }],
        ["lost for longer", false, (stage) => {
          stage.place(0);
          settle();
          expect(strength("7-0"), "the sibling shows first").toBeGreaterThan(0);
          stage.remove(0);
          frames30();
          expect(strength("7-0"), "it is still there, not to be seen").toBe(0);
        }],
        ["back after being lost", true, (stage) => { stage.place(0); settle(); stage.remove(0); frames30(); stage.back(0); frame(); }],
        ["leaving", false, (stage) => {
          stage.place(0);
          settle();
          stage.show({ dropped: true });
          expect(strength("7-0"), "the sibling is still on its way out").toBeGreaterThan(0);
        }],
        ["wanted again before it has left", true, (stage) => {
          stage.place(0);
          settle();
          const sibling = arrow("7-0");
          stage.show({ dropped: true });
          frame();
          expect(strength("7-0"), "the sibling is still on its way out").toBeGreaterThan(0);
          stage.show({});
          expect(arrow("7-0"), "the same arrow, not a new one").toBe(sibling);
        }],
        ["faded away for a strike", true, (stage) => { hidden(stage, { striking: true }); }],
        ["faded away once damage is dealt", true, (stage) => { hidden(stage, { damageDone: true }); }],
        ["dimmed by focus elsewhere", true, (stage) => { stage.place(0); settle(); stage.show({ focus: true }); settle(); }],
        ["waiting on the stack", true, (stage) => {
          stage.place(0);
          settle();
          stage.show({ waiting: true });
          settle();
          expect(strength("7-0"), "the sibling shows, dimmed").toBeGreaterThan(0);
          expect(strength("7-0")).toBeLessThan(1);
        }],
      ])("%s: %s", (_, fanned, arrange) => {
        const stage = twoTargets();
        arrange(stage);
        stage.place(1);
        frame();
        const [from, to] = [start("7-1"), tip("7-1")];
        const share = Math.abs(bend("7-1")) / fullBow(Math.hypot(to.x - from.x, to.y - from.y));
        expect(share).toBeCloseTo(fanned ? 1 : 0, 2);
      });

      it("born while damage is dealt, both are fanned when they show", () => {
        const stage = twoTargets();
        settle();
        // The other spell's arrow is still fading, so new ones are born into the hidden stage.
        stage.show({ damageDone: true });
        stage.place(0);
        stage.place(1);
        frame();
        for (const key of ["7-0", "7-1"]) {
          expect(arrow(key)!.querySelector("[data-arrow-line]")!.getAttribute("d"), key).toBeTruthy();
          expect(strength(key), key).toBe(0);
        }
        settle();
        stage.show({});
        settle();
        for (const key of ["7-0", "7-1"]) {
          expect(strength(key), key).toBe(1);
          expect(Math.abs(bend(key)), key).toBeGreaterThan(0.02);
        }
      });
    });

    it("is straight when nothing is in its way", () => {
      spell();
      settle();
      expect(bend("7-0")).toBeCloseTo(0, 5);
    });

    /** An arrow between two cards, by their ids. */
    const between = (from: number, to: number): ArrowRelation => ({
      key: `${from}-${to}`, tone: "target", source: from,
      from: objectAnchorSelectors(from), to: objectAnchorSelectors(to),
      objectIds: [from, to], blocked: false, concerning: false,
    });

    it.each<[state: string, bends: boolean, arrange: (scene: {
      show: (shown: { damageDone?: boolean; focus?: boolean }) => void;
      lose: () => void;
    }) => void]>([
      ["to be seen", true, () => {}],
      ["faded away", false, ({ lose }) => {
        expect(strength("1-2"), "the arrow across the way shows first").toBeGreaterThan(0);
        lose();
        for (let i = 0; i < 30; i++) frame();
        expect(strength("1-2"), "it is still there, not to be seen").toBe(0);
      }],
      ["hidden along with all the others", true, ({ show }) => {
        show({ focus: true });
        settle();
        show({ focus: true, damageDone: true });
        for (let i = 0; i < 5; i++) frame();
        expect(strength("1-2")).toBe(0);
        expect(strength("5-6"), "the arrows are still being drawn").toBeGreaterThan(0);
      }],
    ])("goes round an arrow across its way only while that one counts: %s", (_, bends, arrange) => {
      // A short level arrow, and a steep one that would cross it near its end: a bend passes outside.
      place("objectId", 1, 120, 240);
      const first = place("objectId", 2, 340, 240);
      place("objectId", 3, 60, 440);
      // A third, out of the way, that the focus keeps to be seen longest.
      place("objectId", 5, 100, 700);
      place("objectId", 6, 400, 700);
      const relations = [between(1, 2), between(3, 4), between(5, 6)];
      const plane = ({ damageDone = false, focus }: { damageDone?: boolean; focus?: boolean }) => (
        <ArrowPlane level="z-10" relations={relations} focus={focus ? { kind: "object", id: "5" } : null}
          striking={false} run={null} damageDone={damageDone} />
      );
      const view = render(plane({}));
      settle();
      arrange({ show: (shown) => view.rerender(plane(shown)), lose: () => { first.remove(); moved(); } });
      place("objectId", 4, 460, 40);
      moved();
      frame();
      if (bends) expect(Math.abs(bend("3-4"))).toBeGreaterThan(0.02);
      else expect(bend("3-4")).toBeCloseTo(0, 5);
    });

    function nameAt(box: DOMRect) {
      const host = place("objectId", 20, 450, 230);
      const name = host.appendChild(document.createElement("span"));
      name.dataset.cardLabel = "";
      boxes.set(name, box);
    }

    it("bends round the part of a name that shows beside the stack panel", () => {
      // The name's middle lies under the panel; its left 15 px show.
      nameAt(new DOMRect(485, 290, 40, 10));
      spell(300);
      settle();
      const shown = new DOMRect(485, 290, 15, 10);
      const line = arrow("7-0")!.querySelector("[data-arrow-line]")!.getAttribute("d")!.match(/-?[\d.]+/g)!.map(Number);
      const onDrawn = (t: number) => {
        const rest = 1 - t;
        return {
          x: rest * rest * line[0] + 2 * rest * t * line[2] + t * t * line[4],
          y: rest * rest * line[1] + 2 * rest * t * line[3] + t * t * line[5],
        };
      };
      for (let i = 0; i <= 500; i++) expect(inside(onDrawn(i / 500), shown), `sample ${i}`).toBe(false);
      const [from, to] = [start("7-0"), tip("7-0")];
      const straight = (t: number) => ({ x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t });
      expect(Array.from({ length: 501 }, (_, i) => straight(i / 500)).some((point) => inside(point, shown))).toBe(true);
    });

    it("stays straight past a name that lies wholly under the stack panel", () => {
      nameAt(new DOMRect(560, 250, 40, 10));
      spell();
      settle();
      expect(bend("7-0")).toBeCloseTo(0, 5);
    });

    it("sees nothing of a name under the stack panel that lies along its side", () => {
      // The straight arrow leaves the panel here, through the name's left side.
      nameAt(new DOMRect(500, 285, 40, 10));
      spell(300);
      settle();
      const [from, to] = [start("7-0"), tip("7-0")];
      expect(bend("7-0")).toBeCloseTo(0, 5);
      expect(from.y + (to.y - from.y) * (from.x - 500) / (from.x - to.x)).toBeGreaterThan(285);
      expect(from.y + (to.y - from.y) * (from.x - 500) / (from.x - to.x)).toBeLessThan(295);
    });

    it("bends round a name in its way", () => {
      const host = place("objectId", 20, 500, 250);
      const name = host.appendChild(document.createElement("span"));
      name.dataset.cardLabel = "";
      const nameBox = new DOMRect(575, 327, 10, 12);
      boxes.set(name, nameBox);
      spell();
      settle();
      // The arrow runs from the stack row's middle (580, 120) to the card's tip
      // (580, 545.6): 425.6 px, so a full bend is 0.15 of its length, and 30% of that
      // takes the curve 9.6 px sideways at its middle, past the name's right edge at 585.
      const [from, to] = [start("7-0"), tip("7-0")];
      const length = Math.hypot(to.x - from.x, to.y - from.y);
      expect(length).toBeCloseTo(425.6, 1);
      expect(Math.abs(bend("7-0"))).toBeCloseTo(0.3 * fullBow(length), 5);
      // Sample the line as drawn: it keeps outside the name.
      const line = arrow("7-0")!.querySelector("[data-arrow-line]")!.getAttribute("d")!.match(/-?[\d.]+/g)!.map(Number);
      const onDrawn = (t: number) => {
        const rest = 1 - t;
        return {
          x: rest * rest * line[0] + 2 * rest * t * line[2] + t * t * line[4],
          y: rest * rest * line[1] + 2 * rest * t * line[3] + t * t * line[5],
        };
      };
      for (let i = 0; i <= 500; i++) expect(inside(onDrawn(i / 500), nameBox), `sample ${i}`).toBe(false);
      // The straight route between those same ends would have gone through the name.
      const straight = (t: number) => ({ x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t });
      expect(Array.from({ length: 501 }, (_, i) => straight(i / 500)).some((point) => inside(point, nameBox))).toBe(true);
    });

    it("draws its line along the curve its bend was chosen by", () => {
      const host = place("objectId", 20, 500, 250);
      // The first name asks for a bend; the second begins where that bend just reaches it.
      for (const box of [new DOMRect(575, 327, 10, 12), new DOMRect(589.15, 327, 10, 12)]) {
        const name = host.appendChild(document.createElement("span"));
        name.dataset.cardLabel = "";
        boxes.set(name, box);
      }
      spell();
      settle();
      const [from, to] = [start("7-0"), tip("7-0")];
      expect(Math.abs(bend("7-0"))).toBeCloseTo(0.3 * fullBow(Math.hypot(to.x - from.x, to.y - from.y)), 5);
      const line = arrow("7-0")!.querySelector("[data-arrow-line]")!.getAttribute("d")!.match(/-?[\d.]+/g)!.map(Number);
      const drawn = Array.from({ length: 2001 }, (_, i) => {
        const [t, rest] = [i / 2000, 1 - i / 2000];
        return {
          x: rest * rest * line[0] + 2 * rest * t * line[2] + t * t * line[4],
          y: rest * rest * line[1] + 2 * rest * t * line[3] + t * t * line[5],
        };
      });
      // Half a pixel into a name is free, and the line comes that near and no further.
      const beside = drawn.filter(({ y }) => y >= 327.5 && y <= 338.5);
      const furthest = Math.max(...beside.map(({ x }) => x));
      expect(furthest).toBeGreaterThan(589.4);
      expect(furthest).toBeLessThan(589.65);
    });
  });

  describe("keeps clear", () => {
    function label(card: HTMLElement, box: DOMRect) {
      const element = card.appendChild(document.createElement("span"));
      element.dataset.cardLabel = "";
      boxes.set(element, box);
      return box;
    }
    const isClear = (box: { left: number; right: number; top: number; bottom: number }) => cleared().some((outline) =>
      outline.left <= box.left && outline.right >= box.right && outline.top <= box.top && outline.bottom >= box.bottom);

    it("of the whole power box of a narrow card, also in a still picture", () => {
      const { giant, angel } = twoAttackers();
      boxes.set(angel, new DOMRect(500, 500, 60, 45));
      const power = label(angel, new DOMRect(536, 531, 27, 17));
      show(game({ [HILL_GIANT]: ON_JACE }));
      settle();
      expect(isClear(power)).toBe(true);
      const { uncover } = cover(giant, angel);
      boxes.set(angel.querySelector("span")!, new DOMRect(10, 10, 27, 17));
      moved();
      settle();
      expect(isClear(power)).toBe(true);
      expect(isClear(new DOMRect(10, 10, 27, 17)), "where the card lies unseen").toBe(false);
      uncover();
    });

    it("of the names of a seat no arrow starts or ends in, before the next frame when its still picture comes away", async () => {
      const { angel } = twoAttackers();
      const before = label(angel, new DOMRect(505, 505, 90, 14));
      show(game({ [HILL_GIANT]: ON_JACE }));
      settle();
      const { uncover } = cover(angel);
      const after = new DOMRect(525, 545, 45, 7);
      boxes.set(angel.children[0], after);
      settle();
      expect([isClear(before), isClear(after)]).toEqual([true, false]);
      uncover();
      await act(async () => {});
      expect([isClear(before), isClear(after)]).toEqual([false, true]);
      settle();
    });

    it("of what shows of a card scrolled halfway out of its row, and of nothing else", () => {
      const { angel } = twoAttackers();
      const row = document.createElement("div");
      row.style.overflowY = "auto";
      boxes.set(row, new DOMRect(400, 560, 400, 300));
      document.body.append(row);
      row.append(angel);
      label(angel, new DOMRect(505, 505, 90, 14));
      const name = [...angel.children][0];
      const power = label(angel, new DOMRect(630, 600, 33, 24));
      show(game({ [HILL_GIANT]: ON_JACE }));
      settle();
      expect(isClear(power)).toBe(true);
      expect(cleared(), "the name is scrolled away").toHaveLength(1);
      // The face ends exactly at the row's edge, and only its power box sticks out.
      boxes.set(row, new DOMRect(400, 300, 400, 320));
      moved();
      settle();
      expect(cleared()).toEqual([
        { left: 505, right: 595, top: 505, bottom: 519 }, { left: 630, right: 663, top: 600, bottom: 620 },
      ]);
      boxes.set(row, new DOMRect(400, 560, 400, 300));
      // Only the overhang of the power box is left of the card.
      boxes.set(angel, new DOMRect(500, 437, 160, 120));
      boxes.set(name, new DOMRect(505, 442, 90, 14));
      boxes.set(angel.children[1], new DOMRect(630, 537, 33, 24));
      moved();
      settle();
      expect(cleared()).toEqual([{ left: 630, right: 663, top: 560, bottom: 561 }]);
    });
  });

  it("doesn't follow a creature that left combat to where it went", () => {
    twoAttackers();
    const bears = place("objectId", 20, 250, 200);
    show(game({}, { blocks: [[20, HILL_GIANT]] }));
    settle();
    const at = start("20:100");
    bears.remove();
    place("objectId", 20, 900, 700);
    show(game({}));
    frame();
    frame();
    expect(start("20:100")).toEqual(at);
  });

  it("lets go of a former target that another arrow still points at", () => {
    const { seat2 } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1, [SERRA_ANGEL]: ON_SEAT_1 }));
    settle();
    seat2.remove();
    show(game({ [HILL_GIANT]: ON_SEAT_2, [SERRA_ANGEL]: ON_SEAT_1 }));
    settle();
    expect([strength("100->p2"), strength("101->p1")]).toEqual([0, 1]);
  });

  it("never draws a finished arrow back in when motion is turned on", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    frame();
    act(() => { usePreferencesStore.setState({ animationSpeedMultiplier: 1 }); });
    frame();
    expect(tip("100->p1").y).toBeLessThan(80);
  });

  it("sleeps through the glow and embers of combat", async () => {
    const { giant } = twoAttackers();
    const line = document.createElement("div");
    line.setAttribute("data-ambient-motion", "");
    const ember = line.appendChild(document.createElement("div"));
    document.body.append(line);
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    ember.style.left = "40%";
    await act(async () => { await Promise.resolve(); });
    expect(frames.size).toBe(0);
    giant.style.left = "3px";
    await act(async () => { await Promise.resolve(); });
    expect(frames.size).toBe(1);
    line.remove();
  });

  it("carries nothing over from a strike or another target into an undone game", () => {
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1, [SERRA_ANGEL]: ON_SEAT_1 }));
    settle();
    act(() => { useAnimationStore.setState({ activeStep: strike, isPlaying: true }); });
    for (let count = 0; count < 20; count++) frame();
    act(() => {
      useAnimationStore.setState({ activeStep: null, isPlaying: false });
      useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1, gameState: game({ [HILL_GIANT]: ON_JACE }) }));
    });
    frame();
    expect(document.querySelectorAll("[data-arrow-key]")).toHaveLength(1);
    expect(strength("100->o50")).toBe(1);
    expect(tip("100->o50").x).toBeGreaterThan(800);
  });

  it("doesn't send out arrows that an undo or a loaded game brings back", () => {
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    act(() => { useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1, gameState: game({ [SERRA_ANGEL]: ON_SEAT_2 }) })); });
    frame();
    expect(strength("101->p2")).toBe(1);
    expect(tip("101->p2").y).toBeLessThan(80);
  });

  it("shows nothing from before an undo while its card is off the page", () => {
    const { giant } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    settle();
    act(() => {
      giant.remove();
      useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1, gameState: game({ [HILL_GIANT]: ON_SEAT_1 }) }));
    });
    frame();
    expect(strength("100->p1")).toBe(0);
    const again = place("objectId", HILL_GIANT, 640, 420);
    moved();
    frame();
    expect(strength("100->p1")).toBe(1);
    expect(inside(start("100->p1"), boxes.get(again)!)).toBe(true);
  });

  it("shows every change at once at animation speed 0", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1 }));
    frame();
    expect(strength("100->p1")).toBe(1);
    expect(tip("100->p1").y).toBeLessThan(80);
    show(game({}));
    frame();
    expect(arrow("100->p1")).toBeNull();
  });

  it("dashes a blocked attack", () => {
    twoAttackers();
    const state = game({ [HILL_GIANT]: ON_SEAT_1 });
    state.combat!.attackers[0].blocked = true;
    show(state);
    settle();
    expect(arrow("100->p1")!.querySelector("[data-arrow-line]")).toHaveAttribute("stroke-dasharray");
  });

  it("steps the other arrows back while the mouse rests on an attacker", () => {
    const { angel } = twoAttackers();
    show(game({ [HILL_GIANT]: ON_SEAT_1, [SERRA_ANGEL]: ON_SEAT_2 }));
    settle();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    vi.spyOn(document, "elementFromPoint").mockReturnValue(angel);
    act(() => { angel.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerType: "mouse" })); });
    frame();
    expect(strength("100->p1"), "not yet").toBe(1);
    act(() => { vi.advanceTimersByTime(250); });
    settle();
    expect([strength("100->p1"), strength("101->p2")]).toEqual([0.3, 1]);
  });
});
