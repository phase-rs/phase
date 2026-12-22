import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../adapter/types.ts";
import { registerMovingCallout, swallowPress } from "../../components/stack/calloutPress.ts";

const dispatched: GameAction[] = [];
vi.mock("../dispatch.ts", () => ({
  dispatchActionWithOutcome: (action: GameAction) => {
    dispatched.push(action);
    return Promise.resolve({ status: "applied" });
  },
  reportActionError: () => {},
}));

const { retainTouchTracking, UN_TOUCH_ATTRIBUTE } = await import("../unTouch.ts");

const touchAction: GameAction = {
  type: "UnAction",
  data: { action: { type: "TouchObject", data: { target: { object_id: 1, incarnation: 0 } } } },
};

describe("Un-card touches and the stack's moving bubble", () => {
  let card: HTMLElement;
  let bubble: HTMLElement;
  let release: () => void;
  let bubbleLeaves: () => void;
  const bubbleArrives = () => {
    bubbleLeaves = registerMovingCallout({ current: bubble });
  };

  beforeEach(() => {
    dispatched.length = 0;
    card = document.createElement("div");
    card.setAttribute("data-permanent-card", "1");
    card.setAttribute(UN_TOUCH_ATTRIBUTE, "1");
    bubble = document.createElement("div");
    document.body.append(card, bubble);
    // The bubble covers the card, but is found only while it takes the pointer.
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: () => (bubble.style.pointerEvents === "auto" ? bubble : card),
    });
    release = retainTouchTracking();
    bubbleArrives();
  });

  afterEach(() => {
    bubbleLeaves();
    release();
    card.remove();
    bubble.remove();
    delete (document as { elementFromPoint?: unknown }).elementFromPoint;
  });

  let screenX = 200;
  function send(type: string, pointerId: number, pointerType: "mouse" | "touch", clientX = 0) {
    const event = new PointerEvent(type, {
      bubbles: true, cancelable: true, pointerId, pointerType, clientX, screenX: (screenX += 1), screenY: 300,
    });
    card.dispatchEvent(event);
    return event;
  }

  it("a finger on the bubble does not touch the card beneath it", () => {
    send("pointerover", 7, "touch");
    send("pointermove", 7, "touch");
    expect(dispatched).toEqual([]);
  });

  it("a mouse that moves onto the bubble does not touch the card hidden beneath it", () => {
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 100, 100));
    send("pointerover", 1, "mouse");
    send("pointermove", 1, "mouse");
    expect(dispatched).toEqual([]);
    bubbleLeaves();
    send("pointermove", 1, "mouse", 5);
    expect(dispatched).toEqual([touchAction]);
  });

  it("a bubble that slides over a still mouse and off again leaves its one touch", () => {
    bubbleLeaves();
    send("pointerover", 1, "mouse");
    bubbleArrives();
    send("pointerover", 1, "mouse");
    bubbleLeaves();
    send("pointerover", 1, "mouse");
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger on the card stays one touch while the bubble slides over it and off again", () => {
    bubbleLeaves();
    send("pointerover", 7, "touch");
    expect(dispatched).toEqual([touchAction]);
    bubbleArrives();
    send("pointermove", 7, "touch");
    bubbleLeaves();
    send("pointermove", 7, "touch");
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger that pressed the bubble and stays there touches nothing once the bubble has gone", () => {
    swallowPress(send("pointerdown", 9, "touch"));
    bubbleLeaves();
    send("pointermove", 9, "touch");
    expect(dispatched).toEqual([]);

    send("pointerup", 9, "touch");
    send("pointerover", 9, "touch");
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger that slides a few pixels off the bubble's edge onto the card's bare face touches it", () => {
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 200, 100));
    // The bubble stays where it is and ends 4 px to the right of the press.
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number) => (x <= 4 && bubble.style.pointerEvents === "auto" ? bubble : card),
    });
    swallowPress(send("pointerdown", 9, "touch"));
    send("pointermove", 9, "touch", 3);
    expect(dispatched).toEqual([]);
    send("pointermove", 9, "touch", 8);
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger that slides off as the bubble's edge moves away touches the card", () => {
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 200, 100));
    swallowPress(send("pointerdown", 9, "touch"));
    bubbleLeaves();
    send("pointermove", 9, "touch", 2);
    expect(dispatched, "a finger that rests").toEqual([]);
    send("pointermove", 9, "touch", 8);
    expect(dispatched).toEqual([touchAction]);
  });

  it.each([[1, "rests", 0], [2, "slides along the settled bubble and back", 30]] as const)(
    "counts %i for a finger held through a bubble that slides over it, settles and leaves, when it %s", (touches, _name, slide) => {
      vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 200, 100));
      let settled = false;
      Object.defineProperty(document, "elementFromPoint", {
        configurable: true, value: () => (settled || bubble.style.pointerEvents === "auto" ? bubble : card),
      });
      bubble.setAttribute("data-stack-callout", "");
      bubbleLeaves();
      send("pointerover", 7, "touch");
      bubbleArrives();
      send("pointermove", 7, "touch", 1);
      bubbleLeaves();
      settled = true;
      send("pointermove", 7, "touch", 0);
      send("pointermove", 7, "touch", slide);
      send("pointermove", 7, "touch", 1);
      settled = false;
      send("pointermove", 7, "touch", 0);
      expect(dispatched).toHaveLength(touches);
    },
  );

  it("a finger that slides from the card onto the bubble and back touches the card twice", () => {
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 100, 100));
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number) => (x > 20 && bubble.style.pointerEvents === "auto" ? bubble : card),
    });
    send("pointerover", 7, "touch");
    send("pointermove", 7, "touch", 60);
    expect(dispatched).toEqual([touchAction]);
    send("pointermove", 7, "touch", 5);
    expect(dispatched).toEqual([touchAction, touchAction]);
  });

  it("a finger that crosses the bubble's edge by a pixel or two and comes back touches the card twice", () => {
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 100, 100));
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number) => (x > 20 && bubble.style.pointerEvents === "auto" ? bubble : card),
    });
    send("pointerover", 7, "touch");
    for (const x of [10, 20, 22, 19]) send("pointermove", 7, "touch", x);
    expect(dispatched).toEqual([touchAction, touchAction]);
  });

  it("a finger that slides along the bubble and back touches the card the bubble uncovers there", () => {
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 200, 100));
    swallowPress(send("pointerdown", 9, "touch"));
    send("pointermove", 9, "touch", 8);
    expect(dispatched).toEqual([]);
    bubbleLeaves();
    send("pointermove", 9, "touch", 2);
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger that slides from the bubble onto the card's bare face touches it", () => {
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 200, 100));
    swallowPress(send("pointerdown", 9, "touch"));
    bubbleLeaves();
    send("pointermove", 9, "touch", 40);
    expect(dispatched).toEqual([touchAction]);
  });
});
