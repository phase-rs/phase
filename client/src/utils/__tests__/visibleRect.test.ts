import { describe, expect, it } from "vitest";
import { visibleRect } from "../visibleRect.ts";

function rect(top: number, bottom: number, left = 0, right = 100): DOMRect {
  return new DOMRect(left, top, right - left, bottom - top);
}

function stubRect(el: Element, r: DOMRect) {
  el.getBoundingClientRect = () => r;
}

describe("visibleRect", () => {
  it("clips rows again at the outer frame above the game log", () => {
    const frame = document.createElement("div");
    frame.dataset.boardScrollport = "";
    const rows = frame.appendChild(document.createElement("div"));
    rows.dataset.seatRowsScroller = "";
    const card = rows.appendChild(document.createElement("div"));
    stubRect(frame, rect(0, 160));
    stubRect(rows, rect(130, 240));
    stubRect(card, rect(150, 200));
    expect(visibleRect(card)).toMatchObject({ top: 150, height: 10 });
    stubRect(card, rect(180, 220));
    expect(visibleRect(card)).toMatchObject({ top: 160, height: 0 });
  });
  it("clamps a scrolled local permanent to its own viewport", () => {
    const rows = document.createElement("div");
    rows.dataset.seatRowsScroller = "";
    const card = rows.appendChild(document.createElement("div"));
    stubRect(rows, rect(50, 150));
    stubRect(card, rect(120, 200));
    expect(visibleRect(card)).toMatchObject({ top: 120, height: 30 });
    stubRect(card, rect(180, 260));
    expect(visibleRect(card)).toMatchObject({ top: 150, height: 0 });
  });
  it("anchors to the inside edge of a split seat scrollbar at non-unit zoom", () => {
    const band = document.createElement("div");
    band.dataset.splitSeats = "";
    const card = document.createElement("div");
    band.append(card);
    stubRect(band, rect(0, 150, 10, 362));
    Object.defineProperties(band, {
      offsetWidth: { value: 704 }, offsetHeight: { value: 300 },
      clientWidth: { value: 688 }, clientHeight: { value: 300 },
    });
    stubRect(card, rect(20, 60, 370, 400));
    expect(visibleRect(card)).toMatchObject({ left: 354, width: 0 });
    stubRect(card, rect(20, 60, 330, 380));
    expect(visibleRect(card)).toMatchObject({ left: 330, width: 24 });
  });

  it("follows a split seat across both horizontal edges as the band scrolls", () => {
    const band = document.createElement("div");
    band.dataset.splitSeats = "";
    const card = document.createElement("div");
    band.append(card);
    stubRect(band, rect(0, 300, 0, 704));
    card.getBoundingClientRect = () => rect(40, 140, 880 - band.scrollLeft, 960 - band.scrollLeft);
    for (const [scroll, left, width] of [[0, 704, 0], [200, 680, 24], [320, 560, 80], [910, 0, 50], [980, 0, 0]]) {
      band.scrollLeft = scroll;
      expect(visibleRect(card)).toMatchObject({ left, width, top: 40, height: 100 });
    }
  });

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
