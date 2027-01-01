import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { useLongPress } from "../useLongPress.ts";

// Which clicks a card takes as the drag's own, and that the mouse's drag starts, over the orders the events below can
// come in.
//
// Before the drag: nothing, or a finger or pen with the mouse's pointer id that went down before the mouse and, before
// the mouse moves, lifts or is cancelled (each followed by its `pointerleave`) or moves far. A finger that goes down
// after the mouse takes the press over, as any second contact does on main.
//
// The mouse's own stream after the drag, in order: its primary button lifts (a `pointerup`, or under a held right
// button a `pointermove`) and in the same step comes the drag's click (on the card, or for a lift off it on an
// ancestor, or none at all), then
// perhaps a move with no button or a right click, then perhaps a second left press, lift and click. Or the lift is
// never seen: `seatActivation` stops a refused release on `window`, and the click after it, so that lift has no drag
// click here. (Legacy WebKit can send a mouse release with a click and no `pointerup` while a finger is down. The hook
// cannot see that lift, and its click reaches the card, as on main.)
// Beside the mouse a finger or pen may tap the card (down, up, click), and the keyboard may click. A tap's
// click names its pointer type, names none (nor an id), or says "mouse", under the mouse's pointer id or one of its
// own. Every click is at the lift's very pixel, the hardest place. Losing the pointer capture is no input of the hook.
//
// The oracle: the mouse's own move starts the drag, exactly the drag's own click is swallowed, and everything else
// reaches the card.

const AT = { clientX: 60, clientY: 10 };
const MOUSE = { pointerId: 1, pointerType: "mouse", isPrimary: true, ...AT };

interface Step {
  name: string;
  run: (card: Element) => void;
  /** A click, and whether the card must get it. */
  reaches?: boolean;
}

function Card({ onClick, onStart }: { onClick: () => void; onStart: () => void }) {
  const press = useLongPress(() => {}, {
    // As `BlockDrag` does: only a mouse press can become a drag.
    drag: (event) => (event.pointerType === "mouse"
      ? { start: () => { onStart(); return true; }, end: () => {} }
      : null),
  });
  return (
    <div data-testid="card" {...press.handlers} onClick={(event) => { if (!press.consumeDragClick(event)) onClick(); }} />
  );
}

/** A click, naming its pointer or not, as the browser does. */
function click(card: Element, pointerType: string | null, pointerId = 1, detail = 1) {
  if (pointerType === null) fireEvent.click(card, { ...AT, detail });
  else fireEvent(card, new PointerEvent("click", { pointerId, pointerType, detail, bubbles: true, ...AT }));
}

// A lift and its click are one step: browsers send both from one release (WebKit `handleMouseReleaseEvent`, UI Events'
// order of mouse events), so no other input comes between.
function interleave<T>(a: T[], b: T[]): T[][] {
  if (!a.length) return [b];
  if (!b.length) return [a];
  return [
    ...interleave(a.slice(1), b).map((rest) => [a[0], ...rest]),
    ...interleave(a, b.slice(1)).map((rest) => [b[0], ...rest]),
  ];
}

function orders(): Step[][] {
  const all: Step[][] = [];
  let nth = 0;
  for (const mode of ["named", "unnamed", "called mouse"]) {
    for (const chorded of [false, true]) {
      // The button lifts as a move while the right one is held, as a `pointerup` otherwise.
      const lift = (name: string): Step => ({
        name,
        run: () => {
          if (chorded) fireEvent.pointerMove(window, { ...MOUSE, button: 0, buttons: 2 });
          else fireEvent.pointerUp(window, { ...MOUSE, button: 0, buttons: 0 });
        },
      });
      const named = mode !== "unnamed";
      const mouseClick = (name: string, reaches: boolean): Step =>
        ({ name, run: (card) => click(card, named ? "mouse" : null), reaches });
      const extras: Step[][] = [
        [],
        [{ name: "idle move", run: (card) => { fireEvent.pointerMove(card, { ...MOUSE, button: -1, buttons: 0 }); } }],
        [
          { name: "right press", run: (card) => { fireEvent.pointerDown(card, { ...MOUSE, button: 2, buttons: 2 }); } },
          { name: "right lift", run: (card) => { fireEvent.pointerUp(card, { ...MOUSE, button: 2, buttons: 0 }); } },
        ],
      ];
      // A lift under a held button is a move, which nothing on `window` stops.
      for (const own of ["on the card", "on an ancestor", "none", ...(chorded ? [] : ["unseen"])]) {
        for (const extra of extras) {
          // With the right button still held, neither an idle move nor a right press can come.
          if (chorded && extra.length) continue;
          for (const again of [false, true]) {
            const dragLift: Step[] = [lift("lift")];
            if (own === "on the card") dragLift.push(mouseClick("the drag's click", false));
            if (own === "on an ancestor") {
              dragLift.push({ name: "the drag's click", run: () => click(document.body, named ? "mouse" : null) });
            }
            const mouse: Step[][] = own === "unseen" ? [] : [dragLift];
            mouse.push(...extra.map((step) => [step]));
            if (again) {
              mouse.push([{
                name: "second press",
                run: (card) => {
                  if (chorded) fireEvent.pointerMove(card, { ...MOUSE, button: 0, buttons: 3 });
                  else fireEvent.pointerDown(card, { ...MOUSE, button: 0, buttons: 1 });
                },
              }], [lift("second lift"), mouseClick("second click", true)]);
            }

            const tapType = nth++ % 2 ? "touch" : "pen";
            // The mouse's own pointer id, which Firefox can give the first finger, and one of the finger's own.
            // A tap sends its compatibility mousedown in the click's own step, unless its press was default-prevented.
            const taps = [MOUSE.pointerId, 7].flatMap((pointerId) => [true, false].map((down) => {
              const finger = { ...MOUSE, pointerId, pointerType: tapType };
              const tap: Step[] = [
              { name: `${tapType} down`, run: (card) => { fireEvent.pointerDown(card, { ...finger, button: 0, buttons: 1 }); } },
              { name: `${tapType} up`, run: (card) => { fireEvent.pointerUp(card, { ...finger, button: 0, buttons: 0 }); } },
              {
                name: "tap click",
                run: (card) => click(card, mode === "named" ? tapType : mode === "unnamed" ? null : "mouse", pointerId),
                reaches: true,
              },
              ];
              const blocks = tap.map((step) => [step]);
              if (down) blocks[2].unshift({ name: "tap mousedown", run: (card) => { fireEvent.mouseDown(card, AT); } });
              // Only a click that says nothing of its own, or only what the mouse's says, can be taken for the drag's.
              const equal = mode === "unnamed" || (mode === "called mouse" && pointerId === MOUSE.pointerId);
              return { tap: blocks, asTheDrags: equal && !down };
            }));
            const keyboard: Step[][] =
              [[{ name: "keyboard click", run: (card) => click(card, named ? "" : null, -1, 0), reaches: true }]];
            for (const { tap: other, asTheDrags } of [
              { tap: [], asTheDrags: false }, { tap: keyboard, asTheDrags: false }, ...taps,
            ]) {
              for (const blocks of interleave(mouse, other)) {
                const order = blocks.flat();
                const at = (name: string) => order.findIndex((step) => step.name === name);
                // What cannot be told apart, and the PR text says so: the lift sent no click, and a finger or pen that
                // had lifted before it, and sends no mousedown, sends one after it, equal to the drag's own in pointer
                // type and id (as far as it names them), detail and point, with no new mouse press between.
                const tapped = at("tap click");
                if (asTheDrags && own === "none" && at(`${tapType} up`) < at("lift") && tapped > at("lift")) {
                  const pressed = order.findIndex((step) => step.name === "second press" || step.name === "right press");
                  if (pressed < 0 || tapped < pressed) continue;
                }
                const label = `${mode}, ${chorded ? "chorded, " : ""}${own === "unseen" ? "lift unseen, " : ""}`;
                all.push(order.map((step, i) => (i ? step : { ...step, name: label + step.name })));
              }
            }
          }
        }
      }
    }
  }
  return all;
}

/** The mouse's press on the card up to the move that starts its drag, with what a finger or pen of the same pointer id
 *  does around it. */
const BEFORE: readonly (readonly string[])[] = [[], ["pointerUp", "pointerLeave"], ["pointerCancel", "pointerLeave"], ["pointerMove"]];

function startDrag(card: Element, n: number, beforeOwnMove: () => void): string {
  const finger = { ...MOUSE, pointerType: n % 8 < 4 ? "touch" : "pen" };
  const between = BEFORE[n % BEFORE.length];
  if (between.length) fireEvent.pointerDown(card, { ...finger, clientX: 10, button: 0, buttons: 1 });
  fireEvent.pointerDown(card, { ...MOUSE, clientX: 10, button: 0, buttons: 1 });
  for (const type of between) {
    const move = type === "pointerMove";
    fireEvent[type as "pointerUp"](card, { ...finger, clientX: move ? 40 : 10, button: move ? -1 : 0, buttons: move ? 1 : 0 });
  }
  beforeOwnMove();
  fireEvent.pointerMove(card, { ...MOUSE, clientX: 40, button: -1, buttons: 1 });
  return between.length ? `${finger.pointerType} ${between.join(" ")} before the drag, ` : "";
}

describe("the clicks a card takes after its drag", () => {
  afterEach(cleanup);

  it("swallows exactly the drag's own click, in every order", () => {
    const all = orders();
    const wrong: string[] = [];
    all.forEach((order, n) => {
      let reached = 0;
      let started = 0;
      const view = render(<Card onClick={() => { reached++; }} onStart={() => { started++; }} />);
      const card = view.getByTestId("card");
      let early = 0;
      const before = startDrag(card, n, () => { early = started; });
      const failed = () => wrong.push(before + order.map((each) => each.name).join(" > "));
      // Nothing starts the drag before the mouse's own move does.
      if (early !== 0 || started !== 1) failed();
      else {
        for (const step of order) {
          const had = reached;
          step.run(card);
          if (step.reaches !== undefined && (reached > had) !== step.reaches) {
            failed();
            break;
          }
        }
      }
      view.unmount();
    });
    // A generator that yields nothing would pass without testing anything.
    expect(all.length).toBeGreaterThan(2000);
    expect(wrong.slice(0, 10)).toEqual([]);
  }, 180_000);
});
