import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../adapter/types.ts";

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
  // The bubble covers the card wherever `covers` says, while it is there.
  let bubbleIsThere = false;
  let covers: (x: number) => boolean;
  const bubbleArrives = () => { bubbleIsThere = true; };
  const bubbleLeaves = () => { bubbleIsThere = false; };
  const at = (x: number) => (bubbleIsThere && covers(x) ? bubble : card);

  beforeEach(() => {
    dispatched.length = 0;
    card = document.createElement("div");
    card.setAttribute("data-permanent-card", "1");
    card.setAttribute(UN_TOUCH_ATTRIBUTE, "1");
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-50, -50, 200, 100));
    bubble = document.createElement("div");
    bubble.setAttribute("data-stack-callout", "");
    covers = () => true;
    document.body.append(card, bubble);
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: at });
    Object.defineProperty(document, "elementsFromPoint", { configurable: true, value: (x: number) => (at(x) === bubble ? [bubble, card] : [card]) });
    release = retainTouchTracking();
    bubbleArrives();
  });

  afterEach(() => {
    release();
    card.remove();
    bubble.remove();
    delete (document as { elementFromPoint?: unknown }).elementFromPoint;
    delete (document as { elementsFromPoint?: unknown }).elementsFromPoint;
  });

  function send(type: string, pointerId: number, pointerType: "mouse" | "touch", clientX = 0) {
    const event = new PointerEvent(type, {
      bubbles: true, cancelable: true, pointerId, pointerType, clientX, screenX: 200 + clientX, screenY: 300,
    });
    at(clientX).dispatchEvent(event);
  }

  it("a finger on the bubble does not touch the card beneath it", () => {
    send("pointerover", 7, "touch");
    send("pointermove", 7, "touch");
    expect(dispatched).toEqual([]);
  });

  it("a mouse that moves onto the bubble touches the card beneath once the bubble leaves it bare", () => {
    send("pointermove", 1, "mouse", 9);
    send("pointermove", 1, "mouse");
    expect(dispatched).toEqual([]);
    bubbleLeaves();
    // The bubble was what the still mouse was on, so the browser reports the card.
    send("pointerover", 1, "mouse");
    expect(dispatched).toEqual([touchAction]);
    send("pointermove", 1, "mouse", 5);
    expect(dispatched).toEqual([touchAction]);
  });

  it("a mouse that leaves the settled bubble by a pixel or two and comes back touches the card each time", () => {
    covers = (x) => x <= 1;
    bubbleLeaves();
    send("pointermove", 1, "mouse");
    bubbleArrives();
    send("pointerover", 1, "mouse");
    expect(dispatched).toEqual([touchAction]);
    for (const x of [1, 2, 1, 2]) send("pointermove", 1, "mouse", x);
    expect(dispatched).toEqual([touchAction, touchAction, touchAction]);
  });

  it.each([[2, "leaves the card's face by 2 px", 2], [1, "stays on the card's face", -2]] as const)(
    "counts %i for a finger just inside the card's edge that %s while the bubble covers it, and comes back once it has gone", (touches, _name, to) => {
      // The face ends at 1.
      vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(-199, -50, 200, 100));
      bubbleLeaves();
      send("pointerover", 7, "touch");
      bubbleArrives();
      send("pointermove", 7, "touch");
      send("pointermove", 7, "touch", to);
      bubbleLeaves();
      send("pointermove", 7, "touch");
      expect(dispatched).toHaveLength(touches);
    },
  );

  it.each([[0, "shifts 1 px", 12], [1, "slides onto the bare card", 30]] as const)(
    "counts %i for a finger that landed on the bubble, slid along it and rests, when the bubble leaves and it %s", (touches, _name, to) => {
      send("pointerover", 9, "touch");
      send("pointerdown", 9, "touch");
      for (const x of [4, 8, 11]) send("pointermove", 9, "touch", x);
      bubbleLeaves();
      send("pointermove", 9, "touch", to);
      expect(dispatched).toHaveLength(touches);
    },
  );

  it("a finger that slides from the bubble straight onto the bare card touches it once", () => {
    covers = (x) => x <= 10;
    send("pointerover", 9, "touch");
    for (const x of [5, 10, 14, 20]) send("pointermove", 9, "touch", x);
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger that landed on the bubble beside the card touches it by crossing onto its face", () => {
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(1, -50, 200, 100));
    send("pointerover", 9, "touch");
    bubbleLeaves();
    send("pointermove", 9, "touch");
    expect(dispatched).toEqual([]);
    send("pointermove", 9, "touch", 2);
    expect(dispatched).toEqual([touchAction]);
  });

  it("a window that moves a bare card under a mouse resting on the bubble touches nothing", () => {
    covers = (x) => x <= 10;
    send("pointermove", 1, "mouse", 9);
    send("pointermove", 1, "mouse");
    // The mouse stays at its screen point; the page under it is another one now.
    card.dispatchEvent(new PointerEvent("pointerover", {
      bubbles: true, cancelable: true, pointerId: 1, pointerType: "mouse", clientX: 40, screenX: 200, screenY: 300,
    }));
    expect(dispatched).toEqual([]);
  });

  it("a bubble that slides over a still mouse and off again leaves its one touch", () => {
    bubbleLeaves();
    send("pointermove", 1, "mouse");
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
    send("pointerover", 9, "touch");
    send("pointerdown", 9, "touch");
    bubbleLeaves();
    send("pointermove", 9, "touch");
    expect(dispatched).toEqual([]);

    send("pointerup", 9, "touch");
    send("pointerover", 9, "touch");
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger that slides a few pixels off the bubble's edge onto the card's bare face touches it", () => {
    // The bubble stays where it is and ends 4 px to the right of the press.
    covers = (x) => x <= 4;
    send("pointerover", 9, "touch");
    send("pointerdown", 9, "touch");
    send("pointermove", 9, "touch", 3);
    expect(dispatched).toEqual([]);
    send("pointermove", 9, "touch", 8);
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger that slides off as the bubble's edge moves away touches the card", () => {
    send("pointerover", 9, "touch");
    send("pointerdown", 9, "touch");
    bubbleLeaves();
    send("pointermove", 9, "touch", 2);
    expect(dispatched, "a finger that rests").toEqual([]);
    send("pointermove", 9, "touch", 8);
    expect(dispatched).toEqual([touchAction]);
  });

  it.each([[1, "rests", 0], [2, "slides along the settled bubble and back", 30]] as const)(
    "counts %i for a finger held through a bubble that slides over it, settles and leaves, when it %s", (touches, _name, slide) => {
        bubbleLeaves();
      send("pointerover", 7, "touch");
      bubbleArrives();
      send("pointermove", 7, "touch", 1);
      // It settles: nothing about where it is changes.
      send("pointermove", 7, "touch", 0);
      send("pointermove", 7, "touch", slide);
      send("pointermove", 7, "touch", 1);
      bubbleLeaves();
      send("pointermove", 7, "touch", 0);
      expect(dispatched).toHaveLength(touches);
    },
  );

  it("a finger that slides from the card onto the bubble and back touches the card twice", () => {
    covers = (x) => x > 20;
    send("pointerover", 7, "touch");
    send("pointermove", 7, "touch", 60);
    expect(dispatched).toEqual([touchAction]);
    send("pointermove", 7, "touch", 5);
    expect(dispatched).toEqual([touchAction, touchAction]);
  });

  it("a finger that crosses the bubble's edge by a pixel or two and comes back touches the card twice", () => {
    covers = (x) => x > 20;
    send("pointerover", 7, "touch");
    for (const x of [10, 20, 22, 19]) send("pointermove", 7, "touch", x);
    expect(dispatched).toEqual([touchAction, touchAction]);
  });

  it("a finger that slides along the bubble and back touches the card the bubble uncovers there", () => {
    send("pointerover", 9, "touch");
    send("pointerdown", 9, "touch");
    send("pointermove", 9, "touch", 8);
    expect(dispatched).toEqual([]);
    bubbleLeaves();
    send("pointermove", 9, "touch", 2);
    expect(dispatched).toEqual([touchAction]);
  });

  it("a finger that slides from the bubble onto the card's bare face touches it", () => {
    send("pointerover", 9, "touch");
    send("pointerdown", 9, "touch");
    bubbleLeaves();
    send("pointermove", 9, "touch", 40);
    expect(dispatched).toEqual([touchAction]);
  });
});
