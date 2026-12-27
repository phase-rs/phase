import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameState } from "../../adapter/types.ts";
import { markPictured, markSeatReplay, pressPath, sendPressCancel, trackSeatActivations } from "../../components/board/seatActivation.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { buildStackEntry, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { KEYWORD_BADGE_ATTRIBUTE, MARKER_LIST_ATTRIBUTE } from "../unTouch.ts";
import type { DispatchOutcome } from "../dispatch.ts";

// A plain function, not `vi.fn`: the tests control the outcome promise directly.
let dispatchImpl: (action: GameAction) => Promise<DispatchOutcome> = () => Promise.resolve({ status: "applied" });
const dispatched: GameAction[] = [];
const reported: { error: unknown; action?: GameAction }[] = [];
vi.mock("../dispatch.ts", () => ({
  dispatchActionWithOutcome: (action: GameAction) => {
    dispatched.push(action);
    return dispatchImpl(action);
  },
  reportActionError: (error: unknown, action?: GameAction) => {
    reported.push({ error, action });
  },
}));

vi.mock("../../components/animation/cardVfx/cardAnchors.ts", async () => {
  const actual = await vi.importActual<{ measureSurface: typeof import("../../components/animation/cardVfx/cardAnchors.ts").measureSurface }>("../../components/animation/cardVfx/cardAnchors.ts");
  return {
    ...actual,
    measureSurface: vi.fn((el: HTMLElement, origin: DOMRectReadOnly) => actual.measureSurface(el, origin)),
  };
});

const { ATTACHMENT_CONTROL_ATTRIBUTE, retainTouchTracking, UN_TOUCH_ATTRIBUTE } = await import("../unTouch.ts");

const touchAction: GameAction = {
  type: "UnAction",
  data: { action: { type: "TouchObject", data: { target: { object_id: 1, incarnation: 0 } } } },
};

describe("Un-card touch pointer boundary", () => {
  let card: HTMLElement;
  let elsewhere: HTMLElement;
  let release: () => void;
  let overScreenX = 200;

  beforeEach(() => {
    dispatched.length = 0;
    reported.length = 0;
    dispatchImpl = () => Promise.resolve({ status: "applied" });
    overScreenX = 200;
    card = document.createElement("div");
    card.setAttribute("data-permanent-card", "1");
    card.setAttribute(UN_TOUCH_ATTRIBUTE, "1");
    elsewhere = document.createElement("div");
    document.body.append(card, elsewhere);
    release = retainTouchTracking();
  });

  afterEach(() => {
    release();
    card.remove();
    elsewhere.remove();
    delete (document as { elementFromPoint?: unknown }).elementFromPoint;
  });

  function over(target: Element, pointerId: number) {
    const init = { bubbles: true, pointerId, pointerType: "mouse", screenX: (overScreenX += 1), screenY: 300 };
    target.dispatchEvent(new PointerEvent("pointerover", init));
    target.dispatchEvent(new PointerEvent("pointermove", init));
  }

  function capturedMove(pointerId: number) {
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId, buttons: 1, pointerType: "touch" }));
  }

  it("consumes a refused touch on both pointer routes, and a later entry still touches", async () => {
    const errors = [
      new Error("Too many of your touches are still waiting to resolve"),
      new Error("Too many of your touches are still waiting to resolve"),
    ];
    let created = 0;
    dispatchImpl = () => Promise.resolve({ status: "refused", error: errors[created++] });

    // Uncaptured route, then captured route: both refused by the engine.
    over(card, 1);
    let under: Element = card;
    Object.defineProperty(document, "elementFromPoint", { value: () => under, configurable: true });
    capturedMove(5);
    expect(dispatched).toEqual([touchAction, touchAction]);
    await Promise.resolve();
    expect(reported).toEqual(errors.map((error) => ({ error, action: touchAction })));

    // A later valid entry on each route still sends exactly one touch.
    dispatchImpl = () => Promise.resolve({ status: "applied" });
    under = elsewhere;
    over(elsewhere, 1);
    under = card;
    over(card, 1);
    under = elsewhere;
    capturedMove(5);
    under = card;
    capturedMove(5);
    expect(dispatched).toEqual([touchAction, touchAction, touchAction, touchAction]);
    await Promise.resolve();
    expect(reported).toHaveLength(2);
  });

  it("reports an engine-refused touch once and an applied touch not at all", async () => {
    const error = new Error("refused");
    dispatchImpl = () => Promise.resolve({ status: "refused", error });
    over(card, 3);
    await Promise.resolve();
    expect(reported).toEqual([{ error, action: touchAction }]);

    dispatchImpl = () => Promise.resolve({ status: "applied" });
    over(elsewhere, 3);
    over(card, 3);
    await Promise.resolve();
    expect(reported).toHaveLength(1);
  });

  it("treats an attachment control inside a touchable card as outside the touch region", () => {
    const control = document.createElement("button");
    control.setAttribute(ATTACHMENT_CONTROL_ATTRIBUTE, "true");
    card.append(control);

    // Uncaptured pointer route: over control, then over card face
    over(control, 1);
    expect(dispatched).toEqual([]);
    over(card, 1);
    expect(dispatched).toEqual([touchAction]);

    // Captured pointer route: move onto control, then card face
    let under: Element = control;
    Object.defineProperty(document, "elementFromPoint", { value: () => under, configurable: true });
    capturedMove(5);
    expect(dispatched).toEqual([touchAction]);
    under = card;
    capturedMove(5);
    expect(dispatched).toEqual([touchAction, touchAction]);
  });

  it("hit-tests zero-button hover moves across element coordinates", async () => {
    const badge = document.createElement("span");
    card.append(badge);

    const cardW = 200;
    const cardH = 300;
    const hostRect = { left: 100, top: 100, right: 300, bottom: 400, width: cardW, height: cardH, x: 100, y: 100, toJSON: () => {} };
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(hostRect as DOMRect);

    // Drive the real measureSurface with 0° upright pose at (200, 250) with 200x300 dimensions.
    const { measureSurface } = await import("../../components/animation/cardVfx/cardAnchors.ts");

    // Set computed style dimensions on the card element.
    card.style.width = `${cardW}px`;
    card.style.height = `${cardH}px`;
    card.style.boxSizing = "border-box";
    card.style.transform = "none";

    // Mock integer offsetWidth/offsetHeight.
    Object.defineProperty(card, "offsetWidth", { value: cardW, configurable: true });
    Object.defineProperty(card, "offsetHeight", { value: cardH, configurable: true });

    // Ensure ancestors (body) don't contribute transforms.
    document.body.style.transform = "none";

    // Verify measureSurface computes the expected pose.
    const measured = measureSurface(card, new DOMRect(0, 0, 0, 0));
    expect(measured.pose.w).toBeCloseTo(cardW, 5);
    expect(measured.pose.h).toBeCloseTo(cardH, 5);
    expect(measured.pose.angleDeg).toBeCloseTo(0, 5);

    const under: Element = badge;
    Object.defineProperty(document, "elementFromPoint", { value: () => under, configurable: true });

    // Pointer enters the badge outboard: clientX = 90 (left of card at 100)
    badge.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: 90, clientY: 200, screenX: 90, screenY: 200 }));
    expect(dispatched).toEqual([]);

    // Zero-button move still outboard
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 95, clientY: 200, screenX: 95, screenY: 200 }));
    expect(dispatched).toEqual([]);

    // Zero-button move crosses inboard: clientX = 110 (one touch)
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 110, clientY: 200, screenX: 110, screenY: 200 }));
    expect(dispatched).toEqual([touchAction]);

    // Zero-button move within inboard area preserves touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 150, clientY: 200, screenX: 150, screenY: 200 }));
    expect(dispatched).toHaveLength(1);

    // Zero-button move outboard clears touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 90, clientY: 200, screenX: 90, screenY: 200 }));
    expect(dispatched).toHaveLength(1);

    // Zero-button move back inboard sends a new touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 110, clientY: 200, screenX: 110, screenY: 200 }));
    expect(dispatched).toEqual([touchAction, touchAction]);
  });

  it("hit-tests pointer motion against a rotated card face", async () => {
    const badge = document.createElement("span");
    card.append(badge);

    // Card tapped with 17° rotation (MTGA default)
    card.setAttribute("data-tap-angle", "17");

    // Untransformed card is 85.7142857x120 (120px height with 5/7 aspect ratio) centered at (200, 250).
    // Rotated by 17°, the actual half-width is 42.857px.
    // A badge point at (-42.95, -18) in local coordinates lies beyond the actual 42.857px half-width
    // but within an integer-rounded 86px (43px half-width) boundary.
    // Both pointer routes must reject the outboard badge point and accept the inboard neighbor (-42.5, -18).
    const cardW = 120 * (5 / 7); // 85.71428571428571
    const cardH = 120;
    const angleDeg = 17;
    const rad = (angleDeg * Math.PI) / 180;
    const cos = Math.cos(rad);
    const sin = Math.sin(rad);
    const bboxW = cardW * cos + cardH * sin;
    const bboxH = cardW * sin + cardH * cos;
    const hostRect = {
      left: 200 - bboxW / 2,
      top: 250 - bboxH / 2,
      right: 200 + bboxW / 2,
      bottom: 250 + bboxH / 2,
      width: bboxW,
      height: bboxH,
      x: 200 - bboxW / 2,
      y: 250 - bboxH / 2,
      toJSON: () => {},
    };
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(hostRect as DOMRect);

    // Drive the real measureSurface with fractional computed dimensions, integer offsetWidth/Height,
    // and the rendered 17° rotation.
    const { measureSurface } = await import("../../components/animation/cardVfx/cardAnchors.ts");

    // Set fractional computed style dimensions on the card element.
    card.style.width = `${cardW}px`;
    card.style.height = `${cardH}px`;
    card.style.boxSizing = "border-box";
    // Apply the 17° rotation via CSS transform (jsdom getComputedStyle reads transform, not rotate).
    card.style.transform = `rotate(${angleDeg}deg)`;

    // Mock integer-rounded offsetWidth/offsetHeight (fallback in measureSurface).
    Object.defineProperty(card, "offsetWidth", { value: Math.round(cardW), configurable: true });
    Object.defineProperty(card, "offsetHeight", { value: Math.round(cardH), configurable: true });

    // Ensure ancestors (body) don't contribute transforms.
    document.body.style.transform = "none";

    // Verify measureSurface computes the expected pose.
    const measured = measureSurface(card, new DOMRect(0, 0, 0, 0));
    expect(measured.pose.w).toBeCloseTo(cardW, 5);
    expect(measured.pose.h).toBeCloseTo(cardH, 5);
    expect(measured.pose.angleDeg).toBeCloseTo(angleDeg, 5);

    let under: Element = badge;
    Object.defineProperty(document, "elementFromPoint", { value: () => under, configurable: true });

    // Outboard badge point: local (-42.95, -18) -> client coordinates
    const outboardX = 200 + (-42.95 * cos - (-18) * sin);
    const outboardY = 250 + (-42.95 * sin + (-18) * cos);
    // Inboard neighbor: local (-42.5, -18) -> client coordinates
    const inboardX = 200 + (-42.5 * cos - (-18) * sin);
    const inboardY = 250 + (-42.5 * sin + (-18) * cos);

    // Route 1 (hovering uncaptured pointer):
    // Pointer enters the badge overhang: outboard point lies outside the fractional face
    badge.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: outboardX, clientY: outboardY, screenX: outboardX, screenY: outboardY }));
    expect(dispatched).toEqual([]);

    // Zero-button move still outboard sends zero touches
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: outboardX, clientY: outboardY, screenX: outboardX, screenY: outboardY }));
    expect(dispatched).toEqual([]);

    // Zero-button move crosses onto the rotated card face: clientX = inboardX, clientY = inboardY (one touch)
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: inboardX, clientY: inboardY, screenX: inboardX, screenY: inboardY }));
    expect(dispatched).toEqual([touchAction]);

    // Zero-button move to host face center (200, 250) preserves touch
    under = card;
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: 200, clientY: 250, screenX: 200, screenY: 250 }));
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 200, clientY: 250, screenX: 200, screenY: 250 }));
    expect(dispatched).toHaveLength(1);

    // Moving back to badge inboard preserves touch
    under = badge;
    badge.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: inboardX, clientY: inboardY, screenX: inboardX, screenY: inboardY }));
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: inboardX, clientY: inboardY, screenX: inboardX, screenY: inboardY }));
    expect(dispatched).toHaveLength(1);

    // Zero-button move outboard to overhang clears touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: outboardX, clientY: outboardY, screenX: outboardX, screenY: outboardY }));
    expect(dispatched).toHaveLength(1);

    // Zero-button move back inboard sends a new touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: inboardX, clientY: inboardY, screenX: inboardX, screenY: inboardY }));
    expect(dispatched).toEqual([touchAction, touchAction]);

    // Moving away to elsewhere ends touch
    under = elsewhere;
    elsewhere.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: 500, clientY: 500, screenX: 500, screenY: 500 }));
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 500, clientY: 500, screenX: 500, screenY: 500 }));
    expect(dispatched).toHaveLength(2);

    // Re-entering host face sends a third touch
    under = card;
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: 200, clientY: 250, screenX: 200, screenY: 250 }));
    expect(dispatched).toEqual([touchAction, touchAction, touchAction]);

    // Route 2 (captured touch pointer):
    // Moving to badge overhang sends no touch
    under = badge;
    capturedMove(5);
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 5, buttons: 1, pointerType: "touch", clientX: outboardX, clientY: outboardY }));
    expect(dispatched).toHaveLength(3);

    // Crossing inboard sends 4th touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 5, buttons: 1, pointerType: "touch", clientX: inboardX, clientY: inboardY }));
    expect(dispatched).toEqual([touchAction, touchAction, touchAction, touchAction]);

    // Moving to host face preserves touch
    under = card;
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 5, buttons: 1, pointerType: "touch", clientX: 200, clientY: 250 }));
    expect(dispatched).toHaveLength(4);

    // Moving back to badge inboard preserves touch
    under = badge;
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 5, buttons: 1, pointerType: "touch", clientX: inboardX, clientY: inboardY }));
    expect(dispatched).toHaveLength(4);

    // Moving back to host face preserves touch
    under = card;
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 5, buttons: 1, pointerType: "touch", clientX: 200, clientY: 250 }));
    expect(dispatched).toHaveLength(4);
  });

  it.each(["pile", "collapse", "row-total"])("touches the %s count's own face only within its bounds", (kind) => {
    const slot = document.createElement("div");
    slot.className = "permanent-count-slot";
    // The meld wrapper surrounds the slot.
    elsewhere.innerHTML = '<div data-melded-card><div></div></div>';
    elsewhere.querySelector("[data-melded-card] > div")!.append(slot);
    slot.append(card);
    card.setAttribute("data-permanent-count-anchor", kind);
    const count = slot.appendChild(document.createElement("button"));
    count.setAttribute("data-permanent-count", kind);
    const text = count.appendChild(document.createElement("span"));
    const art = card.appendChild(document.createElement("img"));
    card.style.cssText = "width: 100px; height: 100px; box-sizing: border-box";
    card.getBoundingClientRect = () => new DOMRect(100, 100, 100, 100);

    const enter = (target: Element, pointerId: number, pointerType: string, clientX: number) => {
      const init = { bubbles: true, pointerId, pointerType, clientX, clientY: 125, screenX: (overScreenX += 1) };
      target.dispatchEvent(new PointerEvent("pointerover", init));
      if (pointerType === "mouse") target.dispatchEvent(new PointerEvent("pointermove", init));
    };
    enter(art, 1, "mouse", 125);
    enter(text, 1, "mouse", 125);
    enter(art, 1, "mouse", 125);
    expect(dispatched).toEqual([touchAction]);

    // Fingers land via pointerover; an outboard count pixel isn't a touch.
    enter(text, 2, "touch", 95);
    expect(dispatched).toEqual([touchAction]);
    enter(text, 3, "touch", 105);
    expect(dispatched).toEqual([touchAction, touchAction]);
  });

  it.each(["mouse", "touch"])("leaves the fan face while its count is under a %s pointer", (pointerType) => {
    const slot = elsewhere.appendChild(document.createElement("div"));
    slot.className = "permanent-count-slot";
    slot.appendChild(document.createElement("div")).append(card);
    card.setAttribute("data-permanent-count-anchor", "fan");
    card.getBoundingClientRect = () => new DOMRect(100, 100, 100, 100);
    const count = slot.appendChild(document.createElement("button"));
    count.setAttribute("data-permanent-count", "fan");

    let hit: Element = elsewhere;
    Object.defineProperty(document, "elementFromPoint", { value: () => hit, configurable: true });
    const pointAt = (target: Element, type: "pointerover" | "pointermove", clientX: number) => {
      hit = target;
      (type === "pointerover" ? target : document).dispatchEvent(new PointerEvent(type, {
        bubbles: true, pointerId: 1, pointerType, clientX, clientY: 125, screenX: clientX,
        buttons: pointerType === "touch" ? 1 : 0,
      }));
    };
    pointAt(elsewhere, "pointerover", 95);
    pointAt(count, "pointerover", 105);
    expect(dispatched).toEqual([]);
    pointAt(card, "pointermove", 125);
    expect(dispatched).toEqual([touchAction]);
    pointAt(count, "pointermove", 105);
    expect(dispatched).toEqual([touchAction]);
    pointAt(card, "pointermove", 125);
    expect(dispatched).toEqual([touchAction, touchAction]);
  });

  describe("marker lists", () => {
    let marker: HTMLElement;
    let list: HTMLElement;
    let listItem: HTMLElement;
    let hits: Element[];

    beforeEach(() => {
      card.getBoundingClientRect = () => new DOMRect(100, 100, 100, 100);
      marker = card.appendChild(document.createElement("button"));
      marker.setAttribute(KEYWORD_BADGE_ATTRIBUTE, "");
      list = elsewhere.appendChild(document.createElement("div"));
      list.setAttribute(MARKER_LIST_ATTRIBUTE, "");
      listItem = list.appendChild(document.createElement("span"));
      hits = [listItem, list, card];
      Object.defineProperty(document, "elementFromPoint", { value: () => hits[0], configurable: true });
      Object.defineProperty(document, "elementsFromPoint", { value: () => hits, configurable: true });
    });

    afterEach(() => {
      Reflect.deleteProperty(document, "elementsFromPoint");
    });

    function pointer(type: "pointerover" | "pointermove", target: Element, clientX = 125) {
      if (target === marker) hits = [marker, card];
      const init = { bubbles: true, pointerId: 1, pointerType: "mouse", clientX, clientY: 125, screenX: (overScreenX += 1) };
      if (type === "pointerover") target.dispatchEvent(new PointerEvent("pointerover", init));
      target.dispatchEvent(new PointerEvent("pointermove", init));
    }

    function overList(under: Element[] = [card]) {
      hits = [listItem, list, ...under];
      pointer("pointerover", listItem);
    }

    it("does not touch again when moving from the marker onto its list over the face and back", () => {
      pointer("pointerover", marker);
      overList();
      pointer("pointerover", marker);
      expect(dispatched).toEqual([touchAction]);
    });

    it("touches again after moving out of the face and back within the list", () => {
      overList();
      // The same underlying element may overhang the face.
      pointer("pointermove", listItem, 95);
      pointer("pointermove", listItem);
      expect(dispatched).toEqual([touchAction, touchAction]);
    });

    it("touches the second card beneath a list rather than the marker's card", () => {
      const second = elsewhere.appendChild(card.cloneNode() as HTMLElement);
      second.setAttribute("data-permanent-card", "2");
      second.setAttribute(UN_TOUCH_ATTRIBUTE, "2");
      second.getBoundingClientRect = () => new DOMRect(200, 100, 100, 100);
      pointer("pointerover", marker);
      hits = [listItem, list, second];
      pointer("pointerover", listItem, 225);
      pointer("pointermove", listItem, 225);
      expect(dispatched).toEqual([
        touchAction,
        { type: "UnAction", data: { action: { type: "TouchObject", data: { target: { object_id: 2, incarnation: 0 } } } } },
      ]);
    });

    it("does not see through an unrelated overlay, even under a marker list", () => {
      pointer("pointerover", marker);
      overList([elsewhere.appendChild(document.createElement("div")), card]);
      expect(dispatched).toEqual([touchAction]);
      pointer("pointerover", marker);
      expect(dispatched).toEqual([touchAction, touchAction]);
    });

    it("keeps one touch when its list lies over the seat's still picture", () => {
      pointer("pointerover", marker);
      const { hold, copyOf } = stillPicture(card);
      overList([copyOf(card)]);
      expect(dispatched).toEqual([touchAction]);
      hold.remove();
      overList();
      pointer("pointerover", marker);
      expect(dispatched, "one contact on one card is one touch").toEqual([touchAction]);
    });
  });

  /** A seat's still picture of `live`: the copy has no data of its own, `markPictured` keeps it beside. */
  function stillPicture(live: HTMLElement) {
    const hold = elsewhere.appendChild(document.createElement("div"));
    hold.setAttribute("data-seat-hold", "");
    const copies = new Map<Element, HTMLElement>();
    const copy = hold.appendChild(live.cloneNode(true) as HTMLElement);
    const nodes = [live, ...live.querySelectorAll<HTMLElement>("*")];
    [copy, ...copy.querySelectorAll<HTMLElement>("*")].forEach((node, i) => {
      markPictured(node, nodes[i]);
      copies.set(nodes[i], node);
      node.getBoundingClientRect = () => nodes[i].getBoundingClientRect();
      for (const { name } of [...node.attributes]) if (name.startsWith("data-")) node.removeAttribute(name);
    });
    return { hold, copyOf: (node: Element) => copies.get(node)! };
  }

  it.each([
    { kind: "pile", touches: 1 },
    { kind: "collapse", touches: 1 },
    { kind: "row-total", touches: 1 },
    // A fan's count is part of no card, on the board and in the picture.
    { kind: "fan", touches: 2 },
  ])("a finger over the $kind count in a still picture makes $touches in all", ({ kind, touches }) => {
    const slot = elsewhere.appendChild(document.createElement("div"));
    slot.className = "permanent-count-slot";
    slot.append(card);
    card.setAttribute("data-permanent-count-anchor", kind);
    card.getBoundingClientRect = () => new DOMRect(100, 100, 100, 100);
    const count = slot.appendChild(document.createElement("button"));
    count.setAttribute("data-permanent-count", kind);

    let hit: Element = card;
    Object.defineProperty(document, "elementFromPoint", { value: () => hit, configurable: true });
    const init = (clientX: number) => ({ bubbles: true, pointerId: 1, pointerType: "touch", buttons: 1, clientX, clientY: 125 });
    const moveTo = (target: Element, clientX: number) => {
      hit = target;
      document.dispatchEvent(new PointerEvent("pointermove", init(clientX)));
    };
    card.dispatchEvent(new PointerEvent("pointerover", init(125)));
    expect(dispatched).toEqual([touchAction]);
    const { hold, copyOf } = stillPicture(slot);
    moveTo(copyOf(count), 105);
    expect(dispatched, "the picture itself is never touched").toHaveLength(1);
    hold.remove();
    moveTo(card, 125);
    expect(dispatched).toHaveLength(touches);
  });

  describe.each(["mouse", "touch"])("a %s press that the seat replays from its still picture", (pointerType) => {
    let hit: Element;
    let count: HTMLElement;

    beforeEach(() => {
      const slot = elsewhere.appendChild(document.createElement("div"));
      slot.className = "permanent-count-slot";
      slot.append(card);
      card.getBoundingClientRect = () => new DOMRect(100, 100, 100, 100);
      count = slot.appendChild(document.createElement("button"));
      hit = elsewhere;
      Object.defineProperty(document, "elementFromPoint", { value: () => hit, configurable: true });
      send("pointermove", elsewhere, 20);
    });

    function setCount(kind: string) {
      card.setAttribute("data-permanent-count-anchor", kind);
      count.setAttribute("data-permanent-count", kind);
      return stillPicture(card.parentElement!);
    }

    function send(type: string, target: Element, clientX: number) {
      hit = target;
      const event = new PointerEvent(type, { bubbles: true, pointerId: 1, pointerType, buttons: 1, clientX, clientY: 125, screenX: clientX });
      target.dispatchEvent(event);
      return event;
    }

    function pressAndReplay(copy: Element, live: Element, clientX: number) {
      const pressed = send("pointerdown", copy, clientX);
      expect(dispatched, "the picture itself is never touched").toEqual([]);
      const replay = new PointerEvent("pointerdown", { bubbles: true, pointerId: 1, pointerType, clientX, clientY: 125, screenX: clientX });
      markSeatReplay(replay, pressed);
      live.dispatchEvent(replay);
      expect(dispatched).toEqual([touchAction]);
    }

    it("touches a pile count's card once", () => {
      const { hold, copyOf } = setCount("pile");
      pressAndReplay(copyOf(count), count, 105);
      send("pointermove", copyOf(card), 125);
      hold.remove();
      send("pointermove", count, 105);
      send("pointermove", card, 125);
      expect(dispatched, "one contact on one card is one touch").toEqual([touchAction]);
    });

    it("touches the card again after it was on the fan's count", () => {
      const { hold, copyOf } = setCount("fan");
      pressAndReplay(copyOf(card), card, 125);
      send("pointermove", copyOf(count), 105);
      send("pointermove", copyOf(card), 125);
      hold.remove();
      send("pointermove", card, 126);
      expect(dispatched).toEqual([touchAction, touchAction]);
    });
  });

  describe("one contact is one touch", () => {
    const added: Element[] = [];

    afterEach(() => {
      for (const node of added.splice(0)) node.remove();
    });

    function touchOver(target: Element, pointerId: number) {
      target.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId, pointerType: "touch" }));
    }

    function moveTo(target: Element | null, pointerId: number) {
      Object.defineProperty(document, "elementFromPoint", { value: () => target, configurable: true });
      document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId, buttons: 1, pointerType: "touch" }));
    }

    function cover() {
      const hold = document.createElement("div");
      hold.setAttribute("data-seat-hold", "");
      const inside = document.createElement("div");
      hold.append(inside);
      added.push(hold);
      document.body.append(hold);
      return { hold, inside };
    }

    function guardCancel(pointerId: number) {
      sendPressCancel(pressPath(card), { pointerId, pointerType: "touch", isPrimary: true, button: 0 });
    }

    it.each([
      { name: "a finger move", kind: "move" as const },
      { name: "a hovering mouse pointerover", kind: "over" as const },
    ])("keeps one touch when $name hits a [data-seat-hold] cover", ({ kind }) => {
      if (kind === "move") touchOver(card, 1);
      else over(card, 1);
      expect(dispatched).toEqual([touchAction]);

      const held = cover();
      if (kind === "move") moveTo(held.inside, 1);
      else over(held.inside, 1);
      expect(dispatched, "the still picture is not an exit from the card").toHaveLength(1);

      held.hold.remove();
      if (kind === "move") moveTo(card, 1);
      else over(card, 1);
      expect(dispatched, "one contact on one card is one touch").toEqual([touchAction]);
    });

    it("keeps one touch through the guard's synthetic pointercancel", () => {
      touchOver(card, 1);
      expect(dispatched).toEqual([touchAction]);

      guardCancel(1);
      moveTo(card, 1);
      expect(dispatched, "the guard calling off its press does not lift the finger").toEqual([touchAction]);
    });

    it.each([
      { name: "a new pointerId", first: 1, second: 2 },
      { name: "the same pointerId reused", first: 1, second: 1 },
    ])("keeps one touch through cover and the guard's cancel, then $name starts a second", ({ first, second }) => {
      touchOver(card, first);
      expect(dispatched).toEqual([touchAction]);

      const held = cover();
      moveTo(held.inside, first);
      guardCancel(first);
      held.hold.remove();
      moveTo(card, first);
      expect(dispatched, "one contact on one card is one touch").toHaveLength(1);

      card.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, pointerId: first, pointerType: "touch" }));
      touchOver(card, second);
      expect(dispatched, "a real lift ends the contact, and the next tap is one more touch").toHaveLength(2);
    });

    it.each(["pointerup", "pointercancel"] as const)("ends the contact on a real %s after the guard's cancel", (end) => {
      touchOver(card, 1);
      guardCancel(1);
      expect(dispatched).toEqual([touchAction]);

      card.dispatchEvent(new PointerEvent(end, { bubbles: true, pointerId: 1, pointerType: "touch" }));
      touchOver(card, 1);
      expect(dispatched, "a real lift ends the contact, and the next tap is one more touch").toHaveLength(2);
    });

    it("starts a new contact after the guard consumes a refused real pointerup", () => {
      const original = useGameStore.getState();
      const pointerId = 9;
      const existing = buildStackEntry({ id: 1, source_id: 1 });
      const setDecision = (window: number) => {
        const state = gameStateFactory.withPlayers(0, 1).priority(0).onTurn(1).build();
        const derived: NonNullable<GameState["derived"]> = {
          ...state.derived,
          waiting_for_identity: "decision",
          priority_window_identity: window,
          state_revision: 10 + window,
        };
        const next = { ...state, phase: "PreCombatMain" as const, stack: [existing], derived };
        useGameStore.setState({
          gameState: next,
          waitingFor: next.waiting_for,
          viewerInteraction: null,
          gameSessionGeneration: 1,
          pendingUndoId: null,
          rewindCount: 0,
          events: [],
        });
      };

      const seat = document.createElement("div");
      seat.dataset.playSurface = "touch-seat";
      const content = document.createElement("div");
      const button = document.createElement("button");
      card.append(button);
      content.append(card);
      seat.append(content);
      document.body.append(seat);
      added.push(seat);

      const tracker = trackSeatActivations(content);
      const heard: string[] = [];
      const listen = (event: Event) => { heard.push(event.type); };
      document.addEventListener("pointerup", listen, true);
      try {
        setDecision(0);
        touchOver(card, pointerId);
        expect(dispatched).toEqual([touchAction]);

        const down = new PointerEvent("pointerdown", {
          bubbles: true, cancelable: true, pointerId, pointerType: "touch",
        });
        expect(button.dispatchEvent(down)).toBe(true);
        setDecision(1);

        const lift = new PointerEvent("pointerup", {
          bubbles: true, cancelable: true, pointerId, pointerType: "touch",
        });
        expect(button.dispatchEvent(lift)).toBe(false);
        expect(lift.defaultPrevented).toBe(true);
        expect(heard).toEqual([]);

        touchOver(card, pointerId);
        expect(dispatched, "a new contact after the consumed lift is a new touch").toEqual([touchAction, touchAction]);
      } finally {
        document.removeEventListener("pointerup", listen, true);
        tracker.dispose();
        useGameStore.setState(original, true);
      }
    });

    it("does not swallow a real entry onto another touchable card under the cover", () => {
      const other = document.createElement("div");
      other.setAttribute("data-permanent-card", "2");
      other.setAttribute(UN_TOUCH_ATTRIBUTE, "2");
      added.push(other);
      document.body.append(other);

      touchOver(card, 1);
      expect(dispatched).toEqual([touchAction]);

      const held = cover();
      moveTo(held.inside, 1);
      expect(dispatched).toHaveLength(1);

      held.hold.remove();
      moveTo(other, 1);
      expect(dispatched, "the other card gets its touch when the cover goes").toHaveLength(2);
      expect(dispatched[1]).toEqual({
        type: "UnAction",
        data: { action: { type: "TouchObject", data: { target: { object_id: 2, incarnation: 0 } } } },
      });
    });

    it("sends nothing for a contact that starts on the cover, then one touch when it moves onto the card", () => {
      const held = cover();
      touchOver(held.inside, 1);
      moveTo(held.inside, 1);
      expect(dispatched).toHaveLength(0);

      held.hold.remove();
      moveTo(card, 1);
      expect(dispatched, "the contact touches the card when the cover goes").toEqual([touchAction]);
    });
  });

  describe("a still mouse touches nothing new", () => {
    const added: Element[] = [];

    afterEach(() => {
      for (const node of added.splice(0)) node.remove();
    });

    function addCard(objectId: number): HTMLElement {
      const other = document.createElement("div");
      other.setAttribute("data-permanent-card", String(objectId));
      other.setAttribute(UN_TOUCH_ATTRIBUTE, String(objectId));
      added.push(other);
      document.body.append(other);
      return other;
    }

    function touchOf(objectId: number): GameAction {
      return {
        type: "UnAction",
        data: { action: { type: "TouchObject", data: { target: { object_id: objectId, incarnation: 0 } } } },
      };
    }

    function fire(
      type: "pointerover" | "pointermove" | "pointerdown",
      target: Element,
      pointerId: number,
      screenX: number,
      screenY: number,
      pointerType = "mouse",
    ) {
      target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId, pointerType, screenX, screenY }));
    }

    it("ignores another card put under the still mouse by the page", () => {
      const other = addCard(2);
      fire("pointerover", card, 1, 100, 100);
      fire("pointermove", card, 1, 100, 100);
      expect(dispatched).toEqual([touchAction]);

      fire("pointerover", other, 1, 100, 100);
      fire("pointermove", other, 1, 100, 100);
      expect(dispatched).toEqual([touchAction]);
    });

    it("touches the new card once when the mouse moves one pixel on it", () => {
      const other = addCard(2);
      fire("pointerover", card, 1, 100, 100);
      fire("pointermove", card, 1, 100, 100);
      fire("pointerover", other, 1, 100, 100);
      fire("pointermove", other, 1, 100, 100);
      expect(dispatched).toEqual([touchAction]);

      fire("pointermove", other, 1, 101, 100);
      expect(dispatched).toEqual([touchAction, touchOf(2)]);

      fire("pointermove", other, 1, 102, 100);
      expect(dispatched).toEqual([touchAction, touchOf(2)]);
    });

    it("touches the new card once on a press at the still point", () => {
      const other = addCard(2);
      fire("pointerover", card, 1, 100, 100);
      fire("pointermove", card, 1, 100, 100);
      fire("pointerover", other, 1, 100, 100);
      fire("pointermove", other, 1, 100, 100);
      expect(dispatched).toEqual([touchAction]);

      fire("pointerdown", other, 1, 100, 100);
      expect(dispatched).toEqual([touchAction, touchOf(2)]);

      fire("pointermove", other, 1, 100, 100);
      expect(dispatched).toEqual([touchAction, touchOf(2)]);
    });

    it("keeps one touch when another element covers and uncovers the card", () => {
      fire("pointerover", card, 1, 100, 100);
      fire("pointermove", card, 1, 100, 100);
      expect(dispatched).toEqual([touchAction]);

      const cover = document.createElement("div");
      added.push(cover);
      document.body.append(cover);
      fire("pointerover", cover, 1, 100, 100);
      fire("pointermove", cover, 1, 100, 100);

      cover.remove();
      fire("pointerover", card, 1, 100, 100);
      fire("pointermove", card, 1, 100, 100);
      expect(dispatched).toEqual([touchAction]);

      fire("pointermove", card, 1, 101, 100);
      expect(dispatched).toEqual([touchAction]);
    });

    describe("when the page slides the touched card out from under the still mouse", () => {
      let cardX = 0;
      const at = (type: "pointerover" | "pointermove", target: Element, x: number) => {
        target.dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, pointerId: 1, pointerType: "mouse", clientX: x, clientY: 10, screenX: x, screenY: 10,
        }));
      };
      beforeEach(() => {
        cardX = 0;
        vi.spyOn(card, "getBoundingClientRect").mockImplementation(() => new DOMRect(cardX, 0, 50, 50));
        at("pointermove", card, 40);
        expect(dispatched).toEqual([touchAction]);
        cardX = 100;
        at("pointerover", elsewhere, 40);
        at("pointermove", elsewhere, 40);
      });

      it("counts the mouse moving straight back onto it as a new touch", () => {
        at("pointerover", card, 110);
        at("pointermove", card, 110);
        expect(dispatched).toEqual([touchAction, touchAction]);
      });

      it.each(["reported", "not reported yet"])("keeps the one contact when the card slides back under it, %s", (report) => {
        cardX = 0;
        if (report === "reported") at("pointerover", card, 40);
        at("pointerover", card, 41);
        at("pointermove", card, 41);
        expect(dispatched).toEqual([touchAction]);
      });
    });

    it("counts a return to the card after the window moved under the still mouse", () => {
      vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 50, 50));
      const under = (x: number) => (x < 50 ? card : elsewhere);
      Object.defineProperty(document, "elementFromPoint", { value: under, configurable: true });
      const at = (type: string, x: number, screenX: number) => under(x).dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId: 1, pointerType: "mouse", clientX: x, clientY: 10, screenX, screenY: 10,
      }));
      at("pointermove", 40, 540);
      // The window moves 30 px to the left: the mouse is beside the card now.
      at("pointerover", 70, 540);
      at("pointerover", 49, 519);
      at("pointermove", 49, 519);
      expect(dispatched).toEqual([touchAction, touchAction]);
    });

    it("counts the mouse moving onto the card's face from a control that appeared under it", () => {
      const control = document.createElement("button");
      control.setAttribute(ATTACHMENT_CONTROL_ATTRIBUTE, "");
      let shown = false;
      const under = (x: number) => (shown && x > 30 ? control : card);
      Object.defineProperty(document, "elementFromPoint", { value: under, configurable: true });
      vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 50, 50));
      const at = (type: string, x: number) => under(x).dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId: 1, pointerType: "mouse", clientX: x, clientY: 10, screenX: x, screenY: 10,
      }));
      at("pointermove", 40);
      expect(dispatched).toEqual([touchAction]);
      card.append(control);
      shown = true;
      at("pointerover", 40);
      expect(dispatched).toEqual([touchAction]);
      at("pointerover", 20);
      at("pointermove", 20);
      expect(dispatched).toEqual([touchAction, touchAction]);
    });

    it("touches the card a captured mouse is dragged onto in one move", () => {
      let under: Element = elsewhere;
      Object.defineProperty(document, "elementFromPoint", { value: () => under, configurable: true });
      fire("pointermove", elsewhere, 1, 100, 100);
      fire("pointerdown", elsewhere, 1, 100, 100);

      // The browser names the capturing element in both events of the one move, and in the one after the release.
      under = card;
      fire("pointerover", elsewhere, 1, 200, 100);
      fire("pointermove", elsewhere, 1, 200, 100);
      fire("pointerover", card, 1, 200, 100);
      expect(dispatched).toEqual([touchAction]);
    });

    it("waits for the first motion when tracking starts under a still mouse", () => {
      fire("pointerover", elsewhere, 1, 100, 100);
      expect(dispatched).toEqual([]);

      fire("pointerover", card, 1, 100, 100);
      expect(dispatched).toEqual([]);

      fire("pointermove", card, 1, 100, 100);
      expect(dispatched).toEqual([touchAction]);
    });

    it.each(["touch", "pen"] as const)("still sends today's touches for a %s when the page moves", (pointerType) => {
      const other = addCard(2);
      fire("pointerover", card, 1, 100, 100, pointerType);
      expect(dispatched).toEqual([touchAction]);

      fire("pointerover", other, 1, 100, 100, pointerType);
      fire("pointermove", other, 1, 100, 100, pointerType);
      expect(dispatched).toEqual([touchAction, touchOf(2)]);
    });
  });
});
