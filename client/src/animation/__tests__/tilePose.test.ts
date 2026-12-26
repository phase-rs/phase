import { afterEach, describe, expect, it } from "vitest";

import { measureOverhang } from "../cardTurn.ts";
import { tileAngle, tileZoom } from "../tilePose.ts";

afterEach(() => { document.body.innerHTML = ""; });

describe("a board tile's pose", () => {
  it("reads an attached card's lean together with its host's, and the scale off the box around them", () => {
    document.body.innerHTML = `
      <div id="row">
        <div data-permanent-card="1" data-tap-angle="90" style="transform: none">
          <div><div data-permanent-card="2" data-tap-angle="8" id="attached"></div></div>
        </div>
      </div>`;
    const row = document.getElementById("row")!;
    row.getBoundingClientRect = () => new DOMRect(0, 0, 150, 50);
    Object.defineProperty(row, "offsetWidth", { value: 300 });
    const attached = document.getElementById("attached")!;

    // As while the layout is measured: the tiles are turned, their transforms bare.
    expect(tileAngle(attached)).toBeCloseTo(98);
    expect(tileZoom(attached)).toBeCloseTo(0.5);
  });
});

describe("a board tile's grown click area", () => {
  it("is as wide as the tile in a wrapper whose layout width rounds up, as a pile's does", () => {
    document.body.innerHTML = `
      <div id="wrapper"><div id="tile" data-permanent-card="1" style="width: 128.6px; height: 100px">
        <div id="mark" data-permanent-pt></div>
      </div></div>`;
    const wrapper = document.getElementById("wrapper")!;
    const tile = document.getElementById("tile")!;
    wrapper.getBoundingClientRect = () => new DOMRect(0, 0, 128.6, 100);
    Object.defineProperty(wrapper, "offsetWidth", { value: 129 });
    tile.getBoundingClientRect = () => new DOMRect(0, 0, 128.6, 100);
    document.getElementById("mark")!.getBoundingClientRect = () => new DOMRect(91.6, 81, 40, 22);

    expect(measureOverhang(tile)!.width).toBeCloseTo(128.6, 5);
  });
});
