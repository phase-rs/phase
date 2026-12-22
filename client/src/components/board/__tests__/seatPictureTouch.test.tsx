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
const { picturedElement } = await import("../seatActivation.ts");
const { retainTouchTracking, UN_TOUCH_ATTRIBUTE } = await import("../../../game/unTouch.ts");

const touchOf = (objectId: number): GameAction => ({
  type: "UnAction",
  data: { action: { type: "TouchObject", data: { target: { object_id: objectId, incarnation: 0 } } } },
});

/** Two touchable Vile Biles in a seat, and a third outside it; a land past its row's edge makes the seat fit itself. */
function Seat() {
  const ref = useRef<HTMLDivElement>(null);
  useFitSeatZoom(ref, true, "1,2,3");
  const touchable = (id: number) => ({ "data-permanent-card": id, [UN_TOUCH_ATTRIBUTE]: id });
  return (<>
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
    <div {...touchable(4)} data-testid="outside" data-rect="300,0,50,50" />
  </>);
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
      // The picture is drawn where the seat was.
      const [x, y, width, height] = ((picturedElement(this) ?? this).getAttribute("data-rect") ?? "0,0,0,0").split(",").map(Number);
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
    const outside = getByTestId("outside");
    const hold = () => container.querySelector<HTMLElement>("[data-seat-hold]");
    // Between and past the two cards there is only their row.
    const under = (root: Element, x: number) => (x < 50 || (x >= 60 && x < 110)
      ? root.querySelectorAll("button")[x < 50 ? 0 : 1]
      : root.querySelectorAll("button")[0].parentElement!.parentElement!);
    // The picture is what a hit test finds, unless it is out of the way.
    vi.spyOn(document, "elementFromPoint").mockImplementation((x) => {
      if (x >= 300) return outside;
      const picture = hold();
      return picture && picture.style.display !== "none" ? under(picture, x) : under(getByTestId("content"), x);
    });
    const pointer = (type: string, x: number, pointerId: number, pointerType: string) => {
      document.elementFromPoint(x, 10)!.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId, pointerType, isPrimary: true, button: 0,
        clientX: x, clientY: 10, screenX: x, screenY: 10, relatedTarget: null,
      }));
    };
    const mouse = (type: string, x: number) => pointer(type, x, 1, "mouse");
    const finger = (type: string, x: number) => pointer(type, x, 7, "touch");
    mouse("pointerover", 10);
    mouse("pointermove", 10);
    expect(dispatched).toEqual([touchOf(1)]);
    container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    expect(hold()).not.toBeNull();
    return { hold, live, mouse, finger };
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

  it("counts a return to the window after a press that was replayed once the mouse had left", async () => {
    const { hold, mouse } = await setup();
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    mouse("pointerdown", 70);
    mouse("pointerup", 70);
    mouse("pointerout", 70);
    expect(dispatched).toEqual([touchOf(1)]);

    await pass(400);
    expect(hold()).toBeNull();
    expect(dispatched, "the press itself").toEqual([touchOf(1), touchOf(2)]);

    mouse("pointerover", 70);
    mouse("pointermove", 70);
    expect(dispatched, "the return to the same point").toEqual([touchOf(1), touchOf(2), touchOf(2)]);
  });

  it("keeps the card the mouse has moved onto when the press before it is replayed", async () => {
    const { mouse } = await setup();
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    mouse("pointerdown", 70);
    mouse("pointerover", 310);
    mouse("pointermove", 310);
    expect(dispatched).toEqual([touchOf(1), touchOf(4)]);

    await pass(60);
    expect(dispatched).toEqual([touchOf(1), touchOf(4), touchOf(2)]);
    mouse("pointermove", 311);
    expect(dispatched, "still the one contact with the card outside").toHaveLength(3);
  });

  it("lets a late replay change nothing once the mouse has left the picture and come back to it", async () => {
    const { hold, mouse } = await setup();
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    mouse("pointerdown", 70);
    mouse("pointerup", 70);
    mouse("pointerout", 70);
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    await pass(400);
    expect(hold()).toBeNull();
    expect(dispatched, "the press itself").toEqual([touchOf(1), touchOf(2)]);
    mouse("pointermove", 71);
    expect(dispatched, "the return to the window").toEqual([touchOf(1), touchOf(2), touchOf(2)]);
  });

  it("counts a return to the card outside after a drag back onto the picture before the replay", async () => {
    const { mouse } = await setup();
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    mouse("pointerdown", 70);
    mouse("pointermove", 310);
    mouse("pointermove", 10);
    await pass(60);
    expect(dispatched).toEqual([touchOf(1), touchOf(4), touchOf(2)]);
    mouse("pointermove", 311);
    expect(dispatched, "the mouse left the card outside and came back").toEqual([touchOf(1), touchOf(4), touchOf(2), touchOf(4)]);
  });

  it("counts each card once when one mouse clicks two of them before the replay", async () => {
    const { hold, mouse } = await setup();
    mouse("pointerdown", 10);
    mouse("pointerup", 10);
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    mouse("pointerdown", 70);
    mouse("pointerup", 70);
    expect(dispatched).toEqual([touchOf(1)]);

    await pass(400);
    expect(hold()).toBeNull();
    expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
    mouse("pointerover", 71);
    mouse("pointermove", 71);
    expect(dispatched, "still the one contact with the second card").toHaveLength(2);
  });

  it("counts two quick presses on one card as one touch, also when the mouse has left", async () => {
    const { mouse } = await setup();
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    for (const type of ["pointerdown", "pointerup", "pointerdown", "pointerup", "pointerout"]) mouse(type, 70);
    await pass(400);
    expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
  });

  it("counts a return to the card from blank space on the picture, and not a still mouse", async () => {
    const { hold, live, mouse } = await setup();
    const uncover = () => live[0].dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
    mouse("pointermove", 11);
    mouse("pointerover", 55);
    mouse("pointermove", 55);
    uncover();
    expect(hold()).toBeNull();
    mouse("pointerover", 55);
    mouse("pointermove", 55);
    expect(dispatched).toEqual([touchOf(1)]);
    mouse("pointerover", 10);
    mouse("pointermove", 10);
    expect(dispatched).toEqual([touchOf(1), touchOf(1)]);
  });

  it("keeps the one contact while the picture comes and goes under a mouse that stays on the card", async () => {
    const { hold, live, mouse } = await setup();
    mouse("pointerover", 10);
    mouse("pointermove", 11);
    live[0].dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
    expect(hold()).toBeNull();
    mouse("pointerover", 11);
    mouse("pointermove", 12);
    expect(dispatched).toEqual([touchOf(1)]);
  });

  it("counts one touch for a finger's press through the picture, and one for its next tap", async () => {
    const { hold, finger } = await setup();
    finger("pointerover", 70);
    finger("pointerdown", 70);
    finger("pointerup", 70);
    finger("pointerout", 70);
    expect(dispatched).toEqual([touchOf(1)]);

    await pass(400);
    expect(hold()).toBeNull();
    expect(dispatched).toEqual([touchOf(1), touchOf(2)]);

    finger("pointerover", 70);
    expect(dispatched).toEqual([touchOf(1), touchOf(2), touchOf(2)]);
  });
});
