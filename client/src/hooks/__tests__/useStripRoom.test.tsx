import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { useStripRoom } from "../useStripRoom.ts";

// jsdom lays nothing out: an element reports the width its data attribute names.
const original = Object.getOwnPropertyDescriptor(Element.prototype, "getBoundingClientRect");
const height = window.innerHeight;

beforeEach(() => {
  Element.prototype.getBoundingClientRect = function sized(this: Element) {
    const w = Number(this.getAttribute("data-w") ?? 0);
    return { x: 0, y: 0, left: 0, top: 0, right: w, bottom: 0, width: w, height: 0, toJSON: () => ({}) } as DOMRect;
  };
});

afterEach(() => {
  cleanup();
  window.innerHeight = height;
  if (original) Object.defineProperty(Element.prototype, "getBoundingClientRect", original);
});

/** Draws a 700px strip zone whose strip needs 640px, and notes a dock's width only while it fits. */
function Probe({ dock, onFits }: { dock: number; onFits: (fits: boolean) => void }) {
  const room = useStripRoom("seat");
  room.noteDockWidth(room.fits ? dock : 0);
  onFits(room.fits);
  return (
    <div data-flex-zone="opponentHud" data-w="700">
      <div data-opponent-strip="" data-w="640" />
    </div>
  );
}

describe("useStripRoom", () => {
  it("keeps a dock that does not fit inline, and looks again when the window's height changes", () => {
    let fits = true;
    const onFits = (value: boolean) => { fits = value; };
    const { rerender } = render(<Probe dock={100} onFits={onFits} />);
    expect(fits, "640 + 100 + 8 is wider than 700").toBe(false);
    // A smaller card on its own changes nothing the hook can see.
    rerender(<Probe dock={40} onFits={onFits} />);
    expect(fits).toBe(false);
    act(() => {
      window.innerHeight = height - 100;
      window.dispatchEvent(new Event("resize"));
    });
    expect(fits, "640 + 40 + 8 fits").toBe(true);
  });
});
