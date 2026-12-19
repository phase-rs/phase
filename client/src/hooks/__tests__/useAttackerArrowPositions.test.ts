import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  ARROW_CONCERNING_WIDTH,
  ARROW_ENDPOINT_GAP,
  ARROW_HEAD_TIP_PROJECTION,
  ARROW_QUIET_WIDTH,
} from "../../components/targeting/arrowVisuals";
import { useAttackerArrowPositions, type AttackerArrow } from "../useAttackerArrowPositions";

describe("useAttackerArrowPositions", () => {
  const callbacks = new Map<number, FrameRequestCallback>();
  let nextFrameId = 1;

  function flushFrames(count: number) {
    for (let i = 0; i < count; i++) {
      const frameCallbacks = Array.from(callbacks.entries());
      callbacks.clear();
      for (const [, callback] of frameCallbacks) {
        callback(performance.now());
      }
    }
  }

  beforeEach(() => {
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      const id = nextFrameId;
      nextFrameId += 1;
      callbacks.set(id, callback);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      callbacks.delete(id);
    });
  });

  afterEach(() => {
    callbacks.clear();
    nextFrameId = 1;
    document.body.innerHTML = "";
    vi.restoreAllMocks();
  });

  it("draws a short arrow when both ends fall back to the same seat plate", () => {
    const plate = document.createElement("div");
    plate.dataset.playerHud = "2";
    plate.getBoundingClientRect = () => new DOMRect(300, 40, 120, 48);
    document.body.append(plate);

    const arrows: AttackerArrow[] = [{
      attackerId: 1,
      target: { kind: "object", objectId: 9 },
      isAtMe: false,
      fromSelectors: ['[data-player-hud="2"]'],
      toSelectors: ['[data-player-hud="2"]'],
    }];
    const { result } = renderHook(() => useAttackerArrowPositions(arrows));
    act(() => flushFrames(6));

    expect(result.current).toHaveLength(1);
    const [{ from, to }] = result.current;
    expect(from.x).toBeCloseTo(to.x);
    expect(from.y - to.y).toBeGreaterThan(20);
  });

  it("remeasures attacker arrows after viewport resize once polling has stabilized", () => {
    const attacker = document.createElement("div");
    attacker.dataset.objectId = "1";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "2";
    document.body.append(attacker, defenderHud);

    let attackerLeft = 10;
    let defenderLeft = 100;

    attacker.getBoundingClientRect = () => ({
      left: attackerLeft,
      top: 20,
      width: 20,
      height: 30,
      right: attackerLeft + 20,
      bottom: 50,
      x: attackerLeft,
      y: 20,
      toJSON: () => ({}),
    } as DOMRect);
    defenderHud.getBoundingClientRect = () => ({
      left: defenderLeft,
      top: 40,
      width: 40,
      height: 20,
      right: defenderLeft + 40,
      bottom: 60,
      x: defenderLeft,
      y: 40,
      toJSON: () => ({}),
    } as DOMRect);

    const arrows: AttackerArrow[] = [
      { attackerId: 1, target: { kind: "player", playerId: 2 }, isAtMe: true },
    ];

    const { result } = renderHook(() => useAttackerArrowPositions(arrows));

    act(() => flushFrames(11));
    expect(result.current).toHaveLength(1);
    expect(result.current[0].key).toBe("1->p2");
    expect(result.current[0].attackerId).toBe(1);
    expect(result.current[0].target).toEqual({ kind: "player", playerId: 2 });
    expect(result.current[0].isAtMe).toBe(true);
    const concerningTip = ARROW_HEAD_TIP_PROJECTION * ARROW_CONCERNING_WIDTH;
    // The viewer's bar stops the visible tip one endpoint gap above its top
    // edge, at the life total's x (here the bar's centre, since this fixture
    // has no life-total child); the router pulls the path end back along its
    // actual end tangent by the head tip projection. The source still stops
    // one gap past its own edge.
    expect(result.current[0].from.x).toBeCloseTo(36, 1);
    expect(result.current[0].from.y).toBeCloseTo(34.84, 1);
    expect(result.current[0].to.x).toBeCloseTo(120, 1);
    expect(result.current[0].to.y).toBeCloseTo(40 - ARROW_ENDPOINT_GAP, 1);
    expect(result.current[0].tipProjection).toBeCloseTo(concerningTip, 1);
    expect(callbacks.size).toBe(0);

    attackerLeft = 40;
    defenderLeft = 200;

    act(() => {
      window.dispatchEvent(new Event("resize"));
      flushFrames(1);
    });

    expect(result.current[0].from.x).toBeCloseTo(66, 1);
    expect(result.current[0].from.y).toBeCloseTo(34.91, 1);
    expect(result.current[0].to.x).toBeCloseTo(220, 1);
    expect(result.current[0].to.y).toBeCloseTo(40 - ARROW_ENDPOINT_GAP, 1);
    expect(result.current[0].tipProjection).toBeCloseTo(concerningTip, 1);
  });

  it("meets a tapped attacker's turned edge, not its portrait box", () => {
    const attacker = document.createElement("div");
    attacker.dataset.objectId = "1";
    Object.defineProperty(attacker, "offsetWidth", { configurable: true, value: 60 });
    Object.defineProperty(attacker, "offsetHeight", { configurable: true, value: 84 });
    // Tapped 90°: screen bounds 84×60 about the card's centre (52, 50).
    attacker.getBoundingClientRect = () => new DOMRect(10, 20, 84, 60);
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "2";
    // One gap below the attacker's centre y: the viewer's visible tip then
    // keeps the target line horizontal, isolating the turned source edge.
    defenderHud.getBoundingClientRect = () => new DOMRect(
      200,
      50 + ARROW_ENDPOINT_GAP,
      40,
      20,
    );
    document.body.append(attacker, defenderHud);
    attacker.style.transform = "matrix(0, 1, -1, 0, 0, 0)";

    const arrows: AttackerArrow[] = [{
      attackerId: 1,
      target: { kind: "player", playerId: 2 },
      isAtMe: true,
    }];
    const { result } = renderHook(() => useAttackerArrowPositions(arrows));
    act(() => flushFrames(6));

    const [{ from }] = result.current;
    // The card's turned half-height (42 px), not its portrait half-width (30),
    // plus the endpoint gap: the head meets the visible edge.
    expect(from.x).toBeCloseTo(52 + 42 + 6, 1);
    expect(from.y).toBeCloseTo(50, 1);
  });

  it("returns a battle card's visible tip one gap off its edge", () => {
    const attacker = document.createElement("div");
    attacker.dataset.objectId = "1";
    attacker.getBoundingClientRect = () => new DOMRect(100, 300, 60, 84);
    const battle = document.createElement("div");
    battle.dataset.objectId = "9";
    battle.getBoundingClientRect = () => new DOMRect(100, 40, 60, 84);
    document.body.append(attacker, battle);

    const arrows: AttackerArrow[] = [
      { attackerId: 1, target: { kind: "object", objectId: 9 }, isAtMe: false },
    ];
    const { result } = renderHook(() => useAttackerArrowPositions(arrows));
    act(() => flushFrames(6));

    const [{ to, tipProjection }] = result.current;
    // Straight up from (130, 342) to the card (top 40, bottom 124): the
    // visible tip stops one gap below its bottom edge, and the router pulls
    // the path end back by the quiet head's projection.
    expect(to.x).toBeCloseTo(130, 1);
    expect(to.y).toBeCloseTo(124 + ARROW_ENDPOINT_GAP, 1);
    expect(tipProjection).toBeCloseTo(ARROW_HEAD_TIP_PROJECTION * ARROW_QUIET_WIDTH, 1);
  });

  it("stops an opponent attack at the plate edge aimed at the life total", () => {
    const attacker = document.createElement("div");
    attacker.dataset.objectId = "1";
    attacker.getBoundingClientRect = () => new DOMRect(680, 300, 60, 84);
    const plate = document.createElement("div");
    plate.dataset.playerHud = "2";
    plate.getBoundingClientRect = () => new DOMRect(500, 40, 260, 48);
    const life = document.createElement("span");
    life.dataset.lifeTotal = "2";
    life.getBoundingClientRect = () => new DOMRect(690, 50, 40, 24);
    plate.append(life);
    document.body.append(attacker, plate);

    const arrows: AttackerArrow[] = [
      { attackerId: 1, target: { kind: "player", playerId: 2 }, isAtMe: false },
    ];
    const { result } = renderHook(() => useAttackerArrowPositions(arrows));
    act(() => flushFrames(6));

    const [{ to, tipProjection }] = result.current;
    // Aimed straight up at the life total's centre (710, 62): the visible tip
    // stops one endpoint gap below the plate's bottom edge (y=88), in the
    // number's x span but outside its rect. The router pulls the path end
    // back along the route's actual end tangent by the quiet head projection.
    expect(to.x).toBeCloseTo(710, 1);
    expect(to.y).toBeCloseTo(88 + ARROW_ENDPOINT_GAP, 1);
    expect(tipProjection).toBeCloseTo(ARROW_HEAD_TIP_PROJECTION * ARROW_QUIET_WIDTH, 1);
    expect(to.x).toBeGreaterThan(690);
    expect(to.x).toBeLessThan(730);
    expect(to.y).toBeGreaterThan(50 + 24);
  });

  it("stops a viewer attack at the bar's top edge above the life total's live x", () => {
    const attacker = document.createElement("div");
    attacker.dataset.objectId = "1";
    attacker.getBoundingClientRect = () => new DOMRect(400, 300, 60, 84);
    const bar = document.createElement("div");
    bar.dataset.playerHud = "0";
    const life = document.createElement("span");
    life.dataset.lifeTotal = "0";
    bar.append(life);
    document.body.append(attacker, bar);
    let barLeft = 100;
    let barTop = 640;
    let lifeLeft = 160;
    bar.getBoundingClientRect = () => new DOMRect(barLeft, barTop, 800, 54);
    life.getBoundingClientRect = () => new DOMRect(lifeLeft, barTop + 14, 50, 25);

    const arrows: AttackerArrow[] = [
      { attackerId: 1, target: { kind: "player", playerId: 0 }, isAtMe: true },
    ];
    const { result } = renderHook(() => useAttackerArrowPositions(arrows));
    act(() => flushFrames(6));

    const concerningTip = ARROW_HEAD_TIP_PROJECTION * ARROW_CONCERNING_WIDTH;
    const [{ tipProjection }] = result.current;
    let [{ to }] = result.current;
    // `to` is the visible tip's target; the router pulls the path end back
    // along the actual end tangent by this projection.
    expect(to.x).toBeCloseTo(185, 1);
    expect(to.y).toBeCloseTo(640 - ARROW_ENDPOINT_GAP, 1);
    expect(tipProjection).toBeCloseTo(concerningTip, 1);

    // The bar is re-centred and the life total moves inside it: no hard-coded x.
    barLeft = 40;
    barTop = 600;
    lifeLeft = 300;
    act(() => {
      window.dispatchEvent(new Event("resize"));
      flushFrames(1);
    });

    to = result.current[0].to;
    expect(to.x).toBeCloseTo(325, 1);
    expect(to.y).toBeCloseTo(600 - ARROW_ENDPOINT_GAP, 1);
  });

  it("aims inside the same plate the arrow ends on, not another surface's life total", () => {
    const attacker = document.createElement("div");
    attacker.dataset.objectId = "1";
    attacker.getBoundingClientRect = () => new DOMRect(400, 300, 60, 84);
    // The arrow ends on the div plate, which has no life total of its own.
    const plate = document.createElement("div");
    plate.dataset.playerHud = "2";
    plate.getBoundingClientRect = () => new DOMRect(500, 40, 260, 48);
    // The rail tab also carries data-player-hud and does have a life total:
    // the aim must not jump to this other surface.
    const rail = document.createElement("button");
    rail.dataset.playerHud = "2";
    rail.getBoundingClientRect = () => new DOMRect(900, 20, 40, 20);
    const railLife = document.createElement("span");
    railLife.dataset.lifeTotal = "2";
    railLife.getBoundingClientRect = () => new DOMRect(905, 25, 20, 10);
    rail.append(railLife);
    document.body.append(attacker, plate, rail);

    const arrows: AttackerArrow[] = [
      { attackerId: 1, target: { kind: "player", playerId: 2 }, isAtMe: false },
    ];
    const { result } = renderHook(() => useAttackerArrowPositions(arrows));
    act(() => flushFrames(6));

    const [{ to, tipProjection }] = result.current;
    // Aim is the resolved plate's centre (630, 64), not the rail life total.
    // The visible tip stops one gap short of the plate's bottom edge along
    // that line; the router trims the path end back by the quiet head.
    expect(to.x).toBeCloseTo(609.23, 1);
    expect(to.y).toBeCloseTo(92.87, 1);
    expect(tipProjection).toBeCloseTo(ARROW_HEAD_TIP_PROJECTION * ARROW_QUIET_WIDTH, 1);
  });

  it("follows a layout mutation after the loop has settled", async () => {
    const attacker = document.createElement("div");
    attacker.dataset.objectId = "1";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "2";
    document.body.append(attacker, defenderHud);

    let attackerLeft = 10;
    attacker.getBoundingClientRect = () => ({
      left: attackerLeft,
      top: 20,
      width: 20,
      height: 30,
      right: attackerLeft + 20,
      bottom: 50,
      x: attackerLeft,
      y: 20,
      toJSON: () => ({}),
    } as DOMRect);
    defenderHud.getBoundingClientRect = () => ({
      left: 100,
      top: 40,
      width: 40,
      height: 20,
      right: 140,
      bottom: 60,
      x: 100,
      y: 40,
      toJSON: () => ({}),
    } as DOMRect);

    const arrows: AttackerArrow[] = [
      { attackerId: 1, target: { kind: "player", playerId: 2 }, isAtMe: false },
    ];

    const { result } = renderHook(() => useAttackerArrowPositions(arrows));

    act(() => flushFrames(11));
    expect(callbacks.size).toBe(0);
    const settled = result.current[0].from.x;

    // The docked log takes width and the board reflows: no resize event, no
    // scroll — only a class change on the board around the cards.
    attackerLeft = 300;
    attacker.classList.add("log-docked");
    await vi.waitFor(() => expect(callbacks.size).toBeGreaterThan(0));

    act(() => flushFrames(2));
    expect(result.current[0].from.x).toBeGreaterThan(settled + 100);
  });
});
