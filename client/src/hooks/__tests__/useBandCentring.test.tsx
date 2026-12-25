import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { useBandCentring } from "../useBandCentring";

const SCREEN = 1366;
const CARD = 160;

/** Lay an element out at `left`, `width` px wide, plus whatever its own transform adds. */
const at = (left: number, width: number, shift = 0) => (node: HTMLElement | null) => {
  if (!node) return;
  if (shift) node.style.transform = `matrix(1, 0, 0, 1, ${shift}, 0)`;
  node.getBoundingClientRect = () => new DOMRect(left + shift, 700, width, 100);
};

/** Five cards beside the action rail. The hand reaches the rail, so its width decides where it is centred. */
function Band({ dragged }: { dragged: number }) {
  useBandCentring(true);
  return (
    <div data-game-board-column ref={at(0, SCREEN)}>
      <div data-player-bar-slot ref={at(0, SCREEN)} />
      <div data-flex-zone="actionRail" ref={at(1200, 166)} />
      <div data-slim-player-hand ref={at(180, 1000)}>
        {[0, 1, 2, 3, 4].map((slot) => (
          <div key={slot} data-hand-card ref={at(200 + slot * 200, CARD, slot === 1 ? dragged : 0)} />
        ))}
      </div>
    </div>
  );
}

const centred = (dragged: number) => {
  render(<Band dragged={dragged} />);
  const shift = document.documentElement.style.getPropertyValue("--band-centre-shift");
  cleanup();
  return shift;
};

beforeEach(() => {
  // Happy DOM has no DOMMatrixReadOnly.
  vi.stubGlobal("DOMMatrixReadOnly", class {
    m41: number;
    constructor(transform: string) { this.m41 = Number(/matrix\([^,]+,[^,]+,[^,]+,[^,]+,\s*([-\d.]+)/.exec(transform)![1]); }
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("centres the hand and the bar on the cards' slots, wherever a held or returning card is painted", () => {
  const resting = centred(0);
  expect(resting).not.toBe("");
  // Counted where it is painted, the card would make the hand wider than the room beside the rail.
  expect(centred(-700)).toBe(resting);
  expect(centred(1000)).toBe(resting);
});
