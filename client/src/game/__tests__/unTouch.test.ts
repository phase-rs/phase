import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../adapter/types.ts";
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

  beforeEach(() => {
    dispatched.length = 0;
    reported.length = 0;
    dispatchImpl = () => Promise.resolve({ status: "applied" });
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
    target.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId, pointerType: "mouse" }));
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
    over(elsewhere, 1);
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
    badge.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: 90, clientY: 200 }));
    expect(dispatched).toEqual([]);

    // Zero-button move still outboard
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 95, clientY: 200 }));
    expect(dispatched).toEqual([]);

    // Zero-button move crosses inboard: clientX = 110 (one touch)
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 110, clientY: 200 }));
    expect(dispatched).toEqual([touchAction]);

    // Zero-button move within inboard area preserves touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 150, clientY: 200 }));
    expect(dispatched).toHaveLength(1);

    // Zero-button move outboard clears touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 90, clientY: 200 }));
    expect(dispatched).toHaveLength(1);

    // Zero-button move back inboard sends a new touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 110, clientY: 200 }));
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
    badge.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: outboardX, clientY: outboardY }));
    expect(dispatched).toEqual([]);

    // Zero-button move still outboard sends zero touches
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: outboardX, clientY: outboardY }));
    expect(dispatched).toEqual([]);

    // Zero-button move crosses onto the rotated card face: clientX = inboardX, clientY = inboardY (one touch)
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: inboardX, clientY: inboardY }));
    expect(dispatched).toEqual([touchAction]);

    // Zero-button move to host face center (200, 250) preserves touch
    under = card;
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: 200, clientY: 250 }));
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 200, clientY: 250 }));
    expect(dispatched).toHaveLength(1);

    // Moving back to badge inboard preserves touch
    under = badge;
    badge.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: inboardX, clientY: inboardY }));
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: inboardX, clientY: inboardY }));
    expect(dispatched).toHaveLength(1);

    // Zero-button move outboard to overhang clears touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: outboardX, clientY: outboardY }));
    expect(dispatched).toHaveLength(1);

    // Zero-button move back inboard sends a new touch
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: inboardX, clientY: inboardY }));
    expect(dispatched).toEqual([touchAction, touchAction]);

    // Moving away to elsewhere ends touch
    under = elsewhere;
    elsewhere.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: 500, clientY: 500 }));
    document.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerId: 1, buttons: 0, pointerType: "mouse", clientX: 500, clientY: 500 }));
    expect(dispatched).toHaveLength(2);

    // Re-entering host face sends a third touch
    under = card;
    card.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId: 1, pointerType: "mouse", clientX: 200, clientY: 250 }));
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
      target.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerId, pointerType, clientX, clientY: 125 }));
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
        bubbles: true, pointerId: 1, pointerType, clientX, clientY: 125,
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
      target.dispatchEvent(new PointerEvent(type, {
        bubbles: true, pointerId: 1, pointerType: "mouse", clientX, clientY: 125,
      }));
    }

    it("does not touch again when moving from the marker onto its list over the face and back", () => {
      pointer("pointerover", marker);
      pointer("pointerover", listItem);
      pointer("pointerover", marker);
      expect(dispatched).toEqual([touchAction]);
    });

    it("touches again after moving out of the face and back within the list", () => {
      pointer("pointerover", listItem);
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
      const overlay = elsewhere.appendChild(document.createElement("div"));
      hits = [listItem, list, overlay, card];
      pointer("pointerover", listItem);
      expect(dispatched).toEqual([touchAction]);
      pointer("pointerover", marker);
      expect(dispatched).toEqual([touchAction, touchAction]);
    });
  });
});
