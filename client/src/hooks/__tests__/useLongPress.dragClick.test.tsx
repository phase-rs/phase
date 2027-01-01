import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { useLongPress } from "../useLongPress.ts";

// Which clicks a card takes as the drag's own, over every order the events below can come in.
//
// The mouse's own stream, in order: its primary button lifts (a `pointerup`, or under a held right button a
// `pointermove`), the drag's click (on the card, or for a lift off it on an ancestor, or none at all), and then perhaps
// a second left press, lift and click. Beside it a finger or a pen may tap the card (down, up, click), and the keyboard may click. Every click is at
// the lift's very pixel, the hardest place. Losing the pointer capture is no input of the hook.
//
// The oracle: exactly the drag's own click is swallowed, everything else reaches the card.

const AT = { clientX: 60, clientY: 10 };
const MOUSE = { pointerId: 1, pointerType: "mouse", isPrimary: true, ...AT };

interface Step {
  name: string;
  run: (card: Element) => void;
  /** A click, and whether the card must get it. */
  reaches?: boolean;
}

function Card({ onClick }: { onClick: () => void }) {
  const press = useLongPress(() => {}, { drag: () => ({ start: () => true, end: () => {} }) });
  return (
    <div data-testid="card" {...press.handlers} onClick={(event) => { if (!press.consumeDragClick(event)) onClick(); }} />
  );
}

/** A click, naming its pointer or not, as the browser does. */
function click(card: Element, pointerType: string | null, pointerId = 1, detail = 1) {
  if (pointerType === null) fireEvent.click(card, { ...AT, detail });
  else fireEvent(card, new PointerEvent("click", { pointerId, pointerType, detail, bubbles: true, ...AT }));
}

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
  for (const named of [true, false]) {
    for (const chorded of [false, true]) {
      for (const own of ["on the card", "on an ancestor", "none"]) {
        for (const again of [false, true]) {
          // The button lifts as a move while the right one is held, as a `pointerup` otherwise.
          const lift = (name: string): Step => ({
            name,
            run: () => {
              if (chorded) fireEvent.pointerMove(window, { ...MOUSE, button: 0, buttons: 2 });
              else fireEvent.pointerUp(window, { ...MOUSE, button: 0, buttons: 0 });
            },
          });
          const mouseClick = (name: string, reaches: boolean): Step =>
            ({ name, run: (card) => click(card, named ? "mouse" : null), reaches });
          const mouse: Step[] = [lift("lift")];
          if (own === "on the card") mouse.push(mouseClick("the drag's click", false));
          if (own === "on an ancestor") {
            mouse.push({ name: "the drag's click", run: () => click(document.body, named ? "mouse" : null) });
          }
          if (again) {
            mouse.push({
              name: "second press",
              run: (card) => {
                if (chorded) fireEvent.pointerMove(card, { ...MOUSE, button: 0, buttons: 3 });
                else fireEvent.pointerDown(card, { ...MOUSE, button: 0, buttons: 1 });
              },
            }, lift("second lift"), mouseClick("second click", true));
          }

          const others: Step[][] = [
            [],
            [{ name: "keyboard click", run: (card) => click(card, named ? "" : null, -1, 0), reaches: true }],
            ...["touch", "pen"].map((pointerType): Step[] => {
              // The mouse's own pointer id, which Firefox can give the first finger.
              const finger = { ...MOUSE, pointerType };
              return [
                { name: `${pointerType} down`, run: (card) => { fireEvent.pointerDown(card, { ...finger, button: 0, buttons: 1 }); } },
                { name: `${pointerType} up`, run: (card) => { fireEvent.pointerUp(card, { ...finger, button: 0, buttons: 0 }); } },
                { name: `${pointerType} click`, run: (card) => click(card, named ? pointerType : null), reaches: true },
              ];
            }),
          ];
          for (const other of others) {
            for (const order of interleave(mouse, other)) {
              const at = (name: string) => order.findIndex((step) => step.name.endsWith(name));
              // What cannot be told apart, and the PR text says so: a click that names no pointer, from a finger or a
              // pen, at the drag's very pixel, while the drag's own click has not come and the mouse was not pressed again.
              const tap = order.findIndex((step) => /^(touch|pen) click$/.test(step.name));
              if (!named && tap > at("lift")) {
                const taken = order.findIndex((step) => step.name === "the drag's click");
                const pressed = order.findIndex((step) => step.name === "second press");
                if ((taken < 0 || tap < taken) && (pressed < 0 || tap < pressed)) continue;
              }
              all.push(order.map((step) => ({ ...step, name: `${named ? "named" : "unnamed"} ${chorded ? "chorded " : ""}${step.name}` })));
            }
          }
        }
      }
    }
  }
  return all;
}

describe("the clicks a card takes after its drag", () => {
  afterEach(cleanup);

  it("swallows exactly the drag's own click, in every order", () => {
    const all = orders();
    const wrong: string[] = [];
    for (const order of all) {
      let reached = 0;
      const view = render(<Card onClick={() => { reached++; }} />);
      const card = view.getByTestId("card");
      fireEvent.pointerDown(card, { ...MOUSE, clientX: 10, button: 0, buttons: 1 });
      fireEvent.pointerMove(card, { ...MOUSE, clientX: 40, button: -1, buttons: 1 });
      for (const step of order) {
        const before = reached;
        step.run(card);
        if (step.reaches !== undefined && (reached > before) !== step.reaches) {
          wrong.push(order.map((each) => each.name).join(" > "));
          break;
        }
      }
      view.unmount();
    }
    // A generator that yields nothing would pass without testing anything.
    expect(all.length).toBeGreaterThan(500);
    expect(wrong.slice(0, 10)).toEqual([]);
  }, 60_000);
});
