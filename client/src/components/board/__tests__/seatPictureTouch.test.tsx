import { act, cleanup, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../../adapter/types.ts";

const dispatched: GameAction[] = [];
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch.ts")>(),
  dispatchActionWithOutcome: (action: GameAction) => {
    dispatched.push(action);
    return Promise.resolve({ status: "applied" });
  },
}));

const { useFitSeatZoom } = await import("../useFitSeatZoom.ts");
const { retainTouchTracking, UN_TOUCH_ATTRIBUTE } = await import("../../../game/unTouch.ts");

const touchOf = (objectId: number): GameAction => ({
  type: "UnAction",
  data: { action: { type: "TouchObject", data: { target: { object_id: objectId, incarnation: 0 } } } },
});

/** Two touchable Vile Biles in a seat; a land past its row's edge makes the seat fit itself. */
function Seat() {
  const ref = useRef<HTMLDivElement>(null);
  useFitSeatZoom(ref, true, "1,2,3");
  const touchable = (id: number) => ({ "data-permanent-card": id, [UN_TOUCH_ATTRIBUTE]: id });
  return (
    <div data-play-surface="0" data-rect="0,0,200,200">
      <div ref={ref} data-testid="content">
        <div data-battlefield-row="creatures" data-rect="0,0,200,100">
          <div {...touchable(1)} data-rect="0,0,50,50"><button type="button">Vile Bile</button></div>
          <div {...touchable(2)} data-rect="60,0,50,50"><button type="button">Vile Bile</button></div>
        </div>
        <div data-battlefield-row="lands" data-rect="0,100,200,100">
          <div data-permanent-card="3" data-rect="180,100,50,50" />
        </div>
      </div>
    </div>
  );
}

const pass = (ms: number) => act(async () => {
  await vi.advanceTimersByTimeAsync(ms);
});

describe("Un-card touches through a seat's still picture", () => {
  let release: () => void;

  beforeEach(() => {
    dispatched.length = 0;
    vi.useFakeTimers();
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      const [x, y, width, height] = (this.getAttribute("data-rect") ?? "0,0,0,0").split(",").map(Number);
      return new DOMRect(x, y, width, height);
    });
    release = retainTouchTracking();
  });

  afterEach(() => {
    release();
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  /** Mounts the seat with the first Vile Bile already touched, then puts the seat's own picture over it. */
  async function setup() {
    const { container, getByTestId } = render(<Seat />);
    await pass(5000);
    const live = [...getByTestId("content").querySelectorAll("button")];
    const hold = () => container.querySelector<HTMLElement>("[data-seat-hold]");
    const at = (x: number) => (x < 55 ? 0 : 1);
    // The picture is what a hit test finds, unless it is out of the way.
    vi.spyOn(document, "elementFromPoint").mockImplementation((x) => {
      const picture = hold();
      return picture && picture.style.display !== "none" ? picture.querySelectorAll("button")[at(x)] : live[at(x)];
    });
    const mouse = (type: string, x: number) => {
      document.elementFromPoint(x, 10)!.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId: 1, pointerType: "mouse", isPrimary: true, button: 0,
        clientX: x, clientY: 10, screenX: x, screenY: 10,
      }));
    };
    mouse("pointerover", 10);
    mouse("pointermove", 10);
    expect(dispatched).toEqual([touchOf(1)]);
    container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    expect(hold()).not.toBeNull();
    return { hold, live, mouse };
  }

  it("does not touch the card the picture uncovers under a mouse that stopped over the picture", async () => {
    const { hold, live, mouse } = await setup();
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    expect(dispatched).toEqual([touchOf(1)]);

    // A key takes the picture down; the mouse is still where it stopped, now over the second card.
    live[0].dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    expect(hold()).toBeNull();
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    expect(dispatched).toEqual([touchOf(1)]);

    mouse("pointermove", 71);
    expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
  });

  it("touches the live card once when a press on the picture is replayed onto it", async () => {
    const { hold, live, mouse } = await setup();
    const pressed = vi.fn();
    live[1].addEventListener("pointerdown", pressed);
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    mouse("pointerdown", 70);
    expect(dispatched).toEqual([touchOf(1)]);

    await pass(60);
    expect(pressed).toHaveBeenCalledOnce();
    expect(hold(), "the picture stays up until the press ends").not.toBeNull();
    expect(dispatched).toEqual([touchOf(1), touchOf(2)]);

    mouse("pointerup", 70);
    await pass(200);
    expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
  });
});
