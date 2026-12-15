import { describe, expect, it } from "vitest";
import { visibleRect } from "../visibleRect.ts";

function rect(top: number, bottom: number, left = 0, right = 100): DOMRect {
  return new DOMRect(left, top, right - left, bottom - top);
}

function stubRect(el: Element, r: DOMRect) {
  el.getBoundingClientRect = () => r;
}

describe("visibleRect", () => {
  it("clips to the nearest matching scrollport ancestor", () => {
    const scroller = document.createElement("div");
    scroller.setAttribute("data-opponent-rows-scroller", "");
    const card = document.createElement("div");
    scroller.appendChild(card);
    document.body.appendChild(scroller);
    stubRect(scroller, rect(0, 100));
    stubRect(card, rect(-50, 50));
    expect(visibleRect(card)).toEqual(rect(0, 50));
    document.body.removeChild(scroller);
  });

  // Sol review finding 4: GameBoard's crowded-split scroller (`data-split-seats`,
  // the same scenario the four-pair adjacent-opponent overlap fix targets) was
  // invisible to this clamp, so an arrow anchored to a card scrolled out of its
  // own track would point past the track's edge instead of clamping to it.
  it("clips to a crowded-split scroller (data-split-seats)", () => {
    const scroller = document.createElement("div");
    scroller.setAttribute("data-split-seats", "");
    const card = document.createElement("div");
    scroller.appendChild(card);
    document.body.appendChild(scroller);
    stubRect(scroller, rect(0, 100));
    stubRect(card, rect(60, 160));
    expect(visibleRect(card)).toEqual(rect(60, 100));
    document.body.removeChild(scroller);
  });
});
