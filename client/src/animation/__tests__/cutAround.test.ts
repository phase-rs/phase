import { describe, expect, it } from "vitest";

import { cutAround } from "../cardAttach.ts";

/** Whether the even-odd clip shows a point. Its corners have no radius here, so each arc is a straight side. */
function shows(clip: string, x: number, y: number): boolean {
  const data = /path\(evenodd, "(.*)"\)/.exec(clip)![1];
  let crossings = 0;
  let start: [number, number] = [0, 0];
  let at: [number, number] = [0, 0];
  const line = (to: [number, number]) => {
    if ((at[1] > y) !== (to[1] > y) && x < at[0] + ((y - at[1]) / (to[1] - at[1])) * (to[0] - at[0])) crossings++;
    at = to;
  };
  for (const [, command, args] of data.matchAll(/([MLHVAZ])([^MLHVAZ]*)/g)) {
    const values = args.trim().split(/\s+/).map(Number);
    if (command === "M") start = at = [values[0], values[1]];
    else if (command === "Z") line(start);
    else if (command === "H") line([values[0], at[1]]);
    else if (command === "V") line([at[0], values[0]]);
    else line([values[values.length - 2], values[values.length - 1]]);
  }
  return crossings % 2 === 1;
}

const box = (x: number, y: number) => ({ x, y, w: 100, h: 60, angleDeg: 0, radius: 0 });

describe("cutAround", () => {
  it("hides a card under every hole, also where two holes overlap", () => {
    const clip = cutAround({ x: 200, y: 200 }, 150, [box(180, 200), box(230, 220)]);

    expect(shows(clip, 140, 180)).toBe(false); // the first hole alone
    expect(shows(clip, 270, 240)).toBe(false); // the second alone
    expect(shows(clip, 205, 210)).toBe(false); // both
    expect(shows(clip, 200, 100)).toBe(true); // neither
    expect(shows(clip, 140, 245)).toBe(true); // beside the second, under the first
  });

  it("reaches no further than the card and what it passes behind", () => {
    const clip = cutAround({ x: 200, y: 200 }, 150, [box(180, 200)]);

    expect(shows(clip, 340, 340)).toBe(true);
    expect(shows(clip, 360, 360)).toBe(false);
    expect(cutAround({ x: 200, y: 200 }, 150, [])).toBe("");
  });
});
