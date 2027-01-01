import { act, cleanup, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameState } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";

const dispatched: GameAction[] = [];
/** What the engine does with a touch, in the tests that have a game. */
let onTouch: ((target: { object_id: number; incarnation: number }) => void) | null = null;
/** Holds the engine's answer to a touch back. */
let delayTouch: (() => Promise<void>) | null = null;
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch.ts")>(),
  dispatchActionWithOutcome: (action: GameAction) => {
    dispatched.push(action);
    if (action.type === "UnAction" && action.data.action.type === "TouchObject") onTouch?.(action.data.action.data.target);
    return (delayTouch?.() ?? Promise.resolve()).then(() => ({ status: "applied" }));
  },
}));

const { useFitSeatZoom } = await import("../useFitSeatZoom.ts");
const { picturedData } = await import("../seatActivation.ts");
const { retainTouchTracking, UN_TOUCH_ATTRIBUTE, UN_TOUCH_INCARNATION_ATTRIBUTE } = await import("../../../game/unTouch.ts");

const touchOf = (objectId: number): GameAction => ({
  type: "UnAction",
  data: { action: { type: "TouchObject", data: { target: { object_id: objectId, incarnation: 0 } } } },
});

/** Two touchable Vile Biles in a seat, and a third outside it; a land past its row's edge makes the seat fit itself. */
function Seat({ fits = true }: { fits?: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  useFitSeatZoom(ref, fits, "1,2,3");
  const touchable = (id: number) => ({ "data-permanent-card": id, "data-object-incarnation": 0, [UN_TOUCH_ATTRIBUTE]: id });
  return (<>
    <div data-play-surface="0" data-rect="0,0,200,200">
      <div ref={ref} data-testid="content">
        <div data-battlefield-row="creatures" data-rect="0,0,200,100">
          <div {...touchable(1)} data-rect="0,0,50,50"><button type="button"><span>Vile Bile</span></button></div>
          <div {...touchable(2)} data-rect="60,0,50,50">
            <button type="button"><span>Vile Bile</span><span data-keyword-badge="" data-rect="110,0,5,10" /></button>
          </div>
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
  /** Whether a finger lands on the first card too, before the picture comes. */
  let fingerFirst = false;

  beforeEach(() => {
    fingerFirst = false;
    dispatched.length = 0;
    vi.useFakeTimers();
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      // The picture is drawn where the seat was.
      const [x, y, width, height] = (picturedData(this)?.get("data-rect") ?? this.getAttribute("data-rect") ?? "0,0,0,0").split(",").map(Number);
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
  async function setup(beforePicture: (scene: { card: HTMLElement; still: () => void }) => void = () => {}) {
    const { container, getByTestId, rerender } = render(<Seat />);
    await pass(5000);
    const live = [...getByTestId("content").querySelectorAll("button")];
    const outside = getByTestId("outside");
    const hold = () => container.querySelector<HTMLElement>("[data-seat-hold]");
    // The art of the card drawn there, or else the row.
    const under = (root: Element, x: number) => {
      const buttons = [...root.querySelectorAll("button")];
      const at = buttons.find((button) => {
        const { left, right } = button.parentElement!.getBoundingClientRect();
        return x >= left && x < right;
      });
      // The second card's badge overhangs its right edge.
      if (!at && x >= 110 && x < 115) return buttons[1].lastElementChild!;
      return at?.firstElementChild ?? buttons[0].parentElement!.parentElement!;
    };
    // The picture is what a hit test finds, unless it is out of the way.
    vi.spyOn(document, "elementFromPoint").mockImplementation((x) => {
      if (x >= 400) return document.body;
      if (x >= 300) return outside;
      const picture = hold();
      return picture && picture.style.display !== "none" ? under(picture, x) : under(getByTestId("content"), x);
    });
    const pointer = (type: string, x: number, pointerId: number, pointerType: string) => {
      document.elementFromPoint(x, 10)!.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId, pointerType, isPrimary: true, button: 0,
        clientX: x, clientY: 10, screenX: x, screenY: 10, relatedTarget: null, detail: type === "click" ? 1 : 0,
      }));
    };
    const mouse = (type: string, x: number) => pointer(type, x, 1, "mouse");
    const finger = (type: string, x: number) => pointer(type, x, 7, "touch");
    mouse("pointerover", 10);
    mouse("pointermove", 10);
    expect(dispatched).toEqual([touchOf(1)]);
    if (fingerFirst) finger("pointerover", 10);
    beforePicture({
      card: live[0].parentElement!,
      still: () => {
        mouse("pointerover", 10);
        mouse("pointermove", 10);
      },
    });
    let pictures = 0;
    /** Puts a new picture of the seat over it. */
    const picture = async () => {
      const before = hold();
      container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", String(pictures += 1));
      await pass(910);
      expect(hold()).not.toBeNull();
      expect(hold()).not.toBe(before);
    };
    await picture();
    return { hold, live, mouse, finger, picture, startOver: () => { rerender(<Seat fits={false} />); rerender(<Seat />); } };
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

  // What a pointer does while the picture is up, step by step, and the touches in all. Vile Bile 1 is
  // touched first. In the seat, 0-50 is Vile Bile 1, 60-110 is Vile Bile 2 and the rest is blank;
  // outside it, 300-350 is Vile Bile 4 and 400 is bare board. The replay comes 50 ms after a press.
  type Step = "slide" | "still" | "uncover" | "replay" | "down" | "up" | "out" | number;
  const SEQUENCES: [string, Step[], number[]][] = [
    ["stays still", ["still", "uncover", "still", 11], [1]],
    ["moves within the card", [20, "uncover", 21], [1]],
    ["moves to blank picture and back after it", [55, "uncover", 10], [1, 1]],
    ["moves to blank picture and back before it goes", [55, 10, "uncover", 11], [1, 1]],
    ["stops on blank picture", [55, "uncover", "still"], [1]],
    ["stops on another card's picture", [70, "uncover", "still"], [1]],
    ["moves onto another card's picture and on, on the live card", [70, "uncover", 71], [1, 2]],
    ["moves onto another card's picture and back", [70, 10, "uncover", 11], [1, 1]],
    ["moves to a card outside the seat", [310, 311], [1, 4]],
    ["moves to a card outside the seat and back", [310, 10, "uncover", 11], [1, 4, 1]],
    ["moves to bare board and back", [400, 10, "uncover", 11], [1, 1]],
    ["leaves the window and comes back to the point", ["out", 10, "uncover", 11], [1, 1]],
    ["leaves the window and comes back after the picture", ["out", "uncover", 10], [1, 1]],
  ];
  const PRESSES: [string, Step[], number[]][] = [
    ["presses the card it is on", ["down", "up", "replay", 11], [1]],
    ["presses another card", [70, "down", "up", "replay", 71], [1, 2]],
    ["holds a press through the replay, off the card and back", [70, "down", "replay", 55, 70, "up", "replay", 71], [1, 2, 2]],
    ["presses and moves within the card", [70, "down", 72, "up", "replay", 73], [1, 2]],
    ["presses and moves to blank picture", [70, "down", "up", 55, "replay", 70], [1, 2, 2]],
    ["presses and moves to the other card", [70, "down", "up", 10, "replay", 11], [1, 2, 1]],
    ["presses and moves to a card outside", [70, "down", "up", 310, "replay", 311], [1, 4, 2]],
    ["presses and moves to bare board", [70, "down", "up", 400, "replay", 70], [1, 2, 2]],
    ["presses and leaves the window", [70, "down", "up", "out", "replay", 70], [1, 2, 2]],
    ["presses blank picture", [55, "down", "up", "replay", 10], [1, 1]],
    ["presses blank picture and moves to a card outside", [55, "down", "up", 310, "replay", 311], [1, 4]],
    ["presses its card, then another", ["down", "up", 70, "down", "up", "replay", 71], [1, 2]],
    ["presses another card, then its own", [70, "down", "up", 10, "down", "up", "replay", 11], [1, 2, 1]],
    ["presses one card twice", [70, "down", "up", "down", "up", "replay", 71], [1, 2]],
    ["presses one card twice with a move off it between", [70, "down", "up", 55, 70, "down", "up", "replay", 71], [1, 2, 2]],
  ];

  async function play(
    steps: readonly Step[], pointerType: "mouse" | "touch",
    { beforePicture, artLoads = false }: { beforePicture?: Parameters<typeof setup>[0]; artLoads?: boolean } = {},
  ) {
    const { hold, live, mouse, finger } = await setup(beforePicture);
    // As CardImage does, the art's element is another one once it has loaded.
    if (artLoads) for (const button of live) button.firstElementChild!.replaceWith(document.createElement("img"));
    const send = pointerType === "mouse" ? mouse : finger;
    let x = 10;
    for (const step of steps) {
      if (step === "uncover") {
        live[0].dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
        expect(hold()).toBeNull();
      } else if (step === "slide") {
        // Behind the picture, the live card moves on.
        live[0].parentElement!.setAttribute("data-rect", "120,0,50,50");
      } else if (step === "replay") await pass(400);
      else if (step === "down" || step === "up" || step === "out") {
        send(`pointer${step}`, x);
        // The click tells the seat that the press is complete.
        if (step === "up") send("click", x);
      }
      else {
        if (step !== "still") x = step;
        // A finger's events all come as moves: the browser captures it where it landed.
        if (pointerType === "mouse") send("pointerover", x);
        send("pointermove", x);
      }
    }
    return [...dispatched];
  }

  it.each(SEQUENCES)("a mouse that %s", async (_name, steps, touches) => {
    expect(await play(steps, "mouse")).toEqual(touches.map(touchOf));
  });

  it.each(PRESSES)("a mouse that %s", async (_name, steps, touches) => {
    expect(await play(steps, "mouse")).toEqual(touches.map(touchOf));
  });

  /** Taps a finger makes on the picture; each landing is a contact of its own. */
  const TAPS: [string, number[], number[]][] = [
    ["a card", [70], [2]],
    ["one card twice", [70, 70], [2, 2]],
    ["two cards", [10, 70], [1, 2]],
    ["blank picture, then a card", [55, 70], [2]],
  ];
  it.each(TAPS)("a finger that taps %s before the replay", async (_name, places, touches) => {
    const { finger } = await setup();
    for (const x of places) for (const type of ["pointerover", "pointerdown", "pointerup", "pointerout", "click"]) finger(type, x);
    await pass(400);
    expect(dispatched.slice(1)).toEqual(touches.map(touchOf));
    finger("pointerover", 71);
    expect(dispatched.slice(1), "the next landing").toEqual([...touches, 2].map(touchOf));
  });

  // The mouse of the setup rests on Vile Bile 1; a finger lands on it as a contact of its own.
  // Resting is contact for a finger: it touches the card the picture uncovers under it.
  const FINGER_SEQUENCES = SEQUENCES.filter(([, steps]) => !steps.includes("out")).map(([name, steps, touches]) => (
    [name, steps, name === "stops on another card's picture" ? [1, 2] : touches] as const
  ));
  it.each(FINGER_SEQUENCES)("a finger that %s", async (_name, steps, touches) => {
    fingerFirst = true;
    expect((await play(steps, "touch")).slice(1)).toEqual(touches.map(touchOf));
  });

  it.each([...SEQUENCES, ...PRESSES])("counts the same for a mouse that %s while the cards' art loads", async (_name, steps, touches) => {
    expect(await play(steps, "mouse", { artLoads: true })).toEqual(touches.map(touchOf));
  });

  it.each(FINGER_SEQUENCES)("counts the same for a finger that %s while the cards' art loads", async (_name, steps, touches) => {
    fingerFirst = true;
    expect((await play(steps, "touch", { artLoads: true })).slice(1)).toEqual(touches.map(touchOf));
  });

  const BEHIND: [string, Step[], number[]][] = [
    ["moves on the card and onto it where it slid behind the picture", [20, "slide", "uncover", 130, 131], [1, 1]],
    ["moves on the card, which slides away behind the picture", [20, "slide", "uncover", "still"], [1]],
  ];
  it.each(BEHIND)("a mouse that %s", async (_name, steps, touches) => {
    expect(await play(steps, "mouse")).toEqual(touches.map(touchOf));
  });
  it.each(BEHIND)("a finger that %s", async (_name, steps, touches) => {
    fingerFirst = true;
    expect((await play(steps, "touch")).slice(1)).toEqual(touches.map(touchOf));
  });

  it.each([
    ["onto its face", [105], 104],
    ["along the badge", [113], 114],
    ["along the badge and onto its face", [113, 105], 104],
  ] as const)("keeps the card a replayed press reached through a badge that overhangs the pictured card, moving %s", async (_name, path, after) => {
    const { hold, live, mouse } = await setup();
    live[1].parentElement!.setAttribute("data-rect", "60,0,60,50");
    mouse("pointerover", 112);
    mouse("pointermove", 112);
    mouse("pointerdown", 112);
    await pass(60);
    expect(hold()).not.toBeNull();
    expect(dispatched, "the replay itself").toEqual([touchOf(1), touchOf(2)]);
    for (const x of path) mouse("pointermove", x);
    const end = path.at(-1)!;
    mouse("pointerup", end);
    mouse("click", end);
    await pass(400);
    expect(hold()).toBeNull();
    mouse("pointermove", after);
    expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
  });

  describe("with a game whose decision a touch changes", () => {
    const install = (window: number, revision: number, target?: { object_id: number; incarnation: number }) => {
      const base = gameStateFactory.withPlayers(0, 1).priority(0).build();
      const gameState: GameState = { ...base, derived: {
        ...base.derived, waiting_for_identity: "decision", priority_window_identity: window, state_revision: revision,
        ...(target ? { own_touch: { target, from_revision: revision - 1 } } : {}),
      } };
      useGameStore.setState({
        gameState, waitingFor: gameState.waiting_for, viewerInteraction: null, gameSessionGeneration: 1, pendingUndoId: null, rewindCount: 0,
      });
    };
    let revision = 10;

    beforeEach(() => {
      revision = 10;
      install(0, revision);
    });

    afterEach(() => {
      onTouch = null;
      delayTouch = null;
      useGameStore.getState().reset();
    });

    /** Presses the second card on the picture until after the replay, and then clicks the first one there. */
    async function pressThenClick() {
      const { hold, live, mouse } = await setup();
      const clicks = live.map((button) => {
        const clicked = vi.fn();
        button.addEventListener("click", clicked);
        return clicked;
      });
      onTouch = (target) => install(revision - 9, revision += 1, target);
      mouse("pointerover", 70);
      mouse("pointermove", 70);
      mouse("pointerdown", 70);
      await pass(60);
      expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
      expect(hold(), "the button is still held").not.toBeNull();
      return { clicks, mouse, hold };
    }

    it("finishes the press whose touch opened a new decision, and takes the next one on the picture", async () => {
      const { clicks, mouse, hold } = await pressThenClick();
      mouse("pointerup", 70);
      mouse("click", 70);
      expect(clicks[1], "the press that touched").toHaveBeenCalledOnce();
      expect(hold()).toBeNull();
      expect(dispatched).toHaveLength(2);
    });

    it("takes a click on another card of the picture after the touch", async () => {
      const { clicks, mouse, hold } = await pressThenClick();
      const picture = hold()!.querySelectorAll("button")[0];
      for (const type of ["pointerdown", "pointerup", "click"]) {
        // Each event is a task of its own, as in a browser: the touch is applied before the lift.
        await pass(0);
        picture.dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, pointerId: 9, pointerType: "touch", button: 0, clientX: 10, clientY: 10, detail: type === "click" ? 1 : 0,
        }));
      }
      expect(clicks[0]).toHaveBeenCalledOnce();
      mouse("pointerup", 70);
    });

    it("goes on taking presses after two touches sent on one board", async () => {
      const { hold, live, mouse } = await setup();
      const clicked = vi.fn();
      live[0].addEventListener("click", clicked);
      const applied: (() => void)[] = [];
      delayTouch = () => new Promise((resolve) => applied.push(resolve));
      const press = (type: string, x: number, pointerId: number) => {
        hold()!.querySelectorAll("button")[x < 50 ? 0 : 1].dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, pointerId, pointerType: "touch", button: 0, clientX: x, clientY: 10, detail: type === "click" ? 1 : 0,
        }));
      };
      // Two fingers press the two cards; the engine answers one after the other.
      press("pointerdown", 10, 8);
      press("pointerdown", 70, 9);
      await pass(60);
      expect(dispatched).toEqual([touchOf(1), touchOf(1), touchOf(2)]);
      for (const [index, id] of [1, 2].entries()) {
        install(index + 1, revision += 1, { object_id: id, incarnation: 0 });
        applied[index]();
        await pass(0);
      }
      delayTouch = null;
      mouse("pointerdown", 10);
      await pass(0);
      mouse("pointerup", 10);
      mouse("click", 10);
      expect(clicked).toHaveBeenCalledOnce();
    });

    // Every way a picture ends with the press's contact still there. The touched card then slides from
    // 60-110 to 120-170 under the still mouse, and the next picture shows it at its new place.
    type Scene = Awaited<ReturnType<typeof setup>>;
    const letGo = async ({ mouse }: Scene) => {
      mouse("pointerup", 70);
      mouse("click", 70);
      await pass(400);
    };
    const ENDINGS: [string, (scene: Scene) => Promise<void> | void][] = [
      ["its press is complete", letGo],
      ["a key takes it down", ({ live }) => { live[0].dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true })); }],
      ["its release is never seen", () => pass(5000)],
      ["the seat's fitting starts over", async ({ hold, startOver }) => {
        startOver();
        expect(hold()).toBeNull();
        await pass(5000);
      }],
      ["the turn changes under the press", async (scene) => { install(5, 20); await letGo(scene); }],
      ["an undo comes under the press", async (scene) => { useGameStore.setState({ rewindCount: 1 }); await letGo(scene); }],
    ];
    describe.each(ENDINGS)("a card touched through a picture, when %s", (_name, end) => {
      async function touchedThroughPicture() {
        const scene = await setup();
        const { mouse, hold } = scene;
        mouse("pointerover", 70);
        mouse("pointermove", 70);
        mouse("pointerdown", 70);
        await pass(60);
        expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
        await end(scene);
        expect(hold()).toBeNull();
        return scene;
      }

      it.each([["reported", true], ["not reported", false]] as const)("counts once more when clicked where it slid, %s by the browser, through the next picture", async (_report, reported) => {
        const { live, mouse, picture } = await touchedThroughPicture();
        live[1].parentElement!.setAttribute("data-rect", "120,0,50,50");
        if (reported) {
          mouse("pointerover", 70);
          mouse("pointermove", 70);
        }
        await picture();
        mouse("pointerover", 130);
        mouse("pointermove", 130);
        for (const type of ["pointerdown", "pointerup", "click"]) mouse(type, 130);
        await pass(400);
        expect(dispatched).toEqual([touchOf(1), touchOf(2), touchOf(2)]);
        mouse("pointermove", 131);
        mouse("pointermove", 140);
        expect(dispatched, "moving within the card").toHaveLength(3);
      });

      it("counts no more when the card stays and is clicked again through the next picture", async () => {
        const { mouse, picture } = await touchedThroughPicture();
        await picture();
        for (const type of ["pointerdown", "pointerup", "click"]) mouse(type, 70);
        await pass(400);
        mouse("pointermove", 71);
        expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
      });

      it("counts the card that came back to the battlefield as a new one through the next picture", async () => {
        const { live, mouse, picture } = await touchedThroughPicture();
        live[1].parentElement!.setAttribute(UN_TOUCH_INCARNATION_ATTRIBUTE, "1");
        await picture();
        for (const type of ["pointerdown", "pointerup", "click"]) mouse(type, 70);
        await pass(400);
        expect(dispatched).toHaveLength(3);
        expect(dispatched[2]).toMatchObject({ data: { action: { data: { target: { object_id: 2, incarnation: 1 } } } } });
      });
    });

    it("still drops the press when something else changed the decision", async () => {
      const { clicks, mouse } = await pressThenClick();
      install(5, 20);
      mouse("pointerup", 70);
      mouse("click", 70);
      expect(clicks[1]).not.toHaveBeenCalled();
    });
  });

  it("counts one touch when the mouse goes from its press on the picture straight onto the live card", async () => {
    const { live, mouse } = await setup();
    mouse("pointerover", 70);
    mouse("pointermove", 70);
    mouse("pointerdown", 70);
    mouse("pointerup", 70);
    mouse("click", 70);
    // The live card reaches past the picture there.
    const hit = vi.mocked(document.elementFromPoint).getMockImplementation()!;
    vi.mocked(document.elementFromPoint).mockImplementation((x, y) => (x >= 100 && x < 110 ? live[1].firstElementChild : hit(x, y)));
    mouse("pointerover", 105);
    mouse("pointermove", 105);
    expect(dispatched).toEqual([touchOf(1), touchOf(2)]);
    await pass(400);
    mouse("pointermove", 106);
    expect(dispatched, "the replay adds none").toEqual([touchOf(1), touchOf(2)]);
  });

  // The touched card slides from 0-50 to 120-170 under the still mouse, and then the picture comes.
  const SLID: [string, Step[], number[]][] = [
    ["stays still", ["still", "uncover", "still"], [1]],
    ["clicks it at its new place", [130, "down", "up", "replay", 131], [1, 1]],
    ["clicks it twice there", [130, "down", "up", "down", "up", "replay", 131], [1, 1]],
    ["moves onto it there", [130, "uncover", 131], [1, 1]],
    ["moves onto it there after the picture", ["uncover", 130, 131], [1, 1]],
    ["moves by blank space onto it there", [55, 130, "uncover", 131], [1, 1]],
    ["clicks another card, then it", [70, "down", "up", 130, "down", "up", "replay", 131], [1, 2, 1]],
    ["leaves the window and clicks it there", ["out", 130, "down", "up", "replay", 131], [1, 1]],
  ];
  describe.each([["reported", true], ["not reported", false]] as const)("once the touched card has slid away, %s by the browser", (_name, reported) => {
    // Back on the live card, only the browser's report tells that it had slid.
    it.each(SLID.filter(([, steps]) => reported || steps[0] !== "uncover"))("a mouse that %s", async (_row, steps, touches) => {
      const beforePicture: Parameters<typeof setup>[0] = ({ card, still }) => {
        card.setAttribute("data-rect", "120,0,50,50");
        if (reported) still();
      };
      expect(await play(steps, "mouse", { beforePicture })).toEqual(touches.map(touchOf));
    });
  });
});
