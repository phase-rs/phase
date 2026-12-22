import { afterEach, describe, expect, it } from "vitest";

import { tileAngle, tileZoom } from "../tilePose.ts";

afterEach(() => { document.body.innerHTML = ""; });

describe("a board tile's pose", () => {
  it("reads an attached card's lean together with its host's, and the scale off the box around them", () => {
    document.body.innerHTML = `
      <div id="row">
        <div data-permanent-card="1" style="transform: matrix(0, 1, -1, 0, 0, 0)">
          <div><div data-permanent-card="2" id="attached"></div></div>
        </div>
      </div>`;
    const row = document.getElementById("row")!;
    row.getBoundingClientRect = () => new DOMRect(0, 0, 150, 50);
    Object.defineProperty(row, "offsetWidth", { value: 300 });
    const attached = document.getElementById("attached")!;

    expect(tileAngle(attached)).toBeCloseTo(90);
    expect(tileZoom(attached)).toBeCloseTo(0.5);
  });
});
