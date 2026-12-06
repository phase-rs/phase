import { describe, expect, it } from "vitest";

import { tapSweepHalfExtents, tapSweepOrbit } from "../tapGeometry.ts";

/** Half the width and height of a centered `width` x `height` card's box turned `degrees`. */
function turnedHalfExtents(width: number, height: number, degrees: number) {
  const angle = degrees * Math.PI / 180;
  const cos = Math.abs(Math.cos(angle));
  const sin = Math.abs(Math.sin(angle));
  return { inline: (width * cos + height * sin) / 2, block: (width * sin + height * cos) / 2 };
}

describe("tapSweepHalfExtents", () => {
  // A 60 x 84 card face, and the angles a card taps to: compact 12, MTGA 17, classic 90.
  for (const angle of [12, 17, 90]) {
    it(`holds the untapped box, the ${angle} degree tapped box and every box between`, () => {
      const swept = tapSweepHalfExtents(60, 84, angle);
      for (let degrees = 0; degrees <= angle; degrees += 0.5) {
        const turned = turnedHalfExtents(60, 84, degrees);
        expect(swept.inline).toBeGreaterThanOrEqual(turned.inline - 1e-9);
        expect(swept.block).toBeGreaterThanOrEqual(turned.block - 1e-9);
      }
    });
  }

  it("holds the spring's overshoot past the tapped angle", () => {
    // The tap spring overshoots 17 degrees by about a tenth.
    const swept = tapSweepHalfExtents(60, 84, 17);
    const overshot = turnedHalfExtents(60, 84, 18.5);
    expect(swept.block).toBeGreaterThanOrEqual(overshot.block);
    expect(swept.inline).toBeGreaterThanOrEqual(overshot.inline);
  });

  it("is the plain box for a card that never turns", () => {
    expect(tapSweepHalfExtents(60, 84, 0)).toEqual({ inline: 30, block: 42 });
  });
});

describe("tapSweepOrbit", () => {
  it("holds how far an attachment's center moves while its host turns", () => {
    // A center 30 px from the host's: the chord of the host's 17 degree turn.
    const chord = 2 * 30 * Math.sin(17 * Math.PI / 360);
    expect(tapSweepOrbit(30, 17)).toBeGreaterThanOrEqual(chord);
    expect(tapSweepOrbit(30, 90)).toBeLessThanOrEqual(60);
    expect(tapSweepOrbit(0, 90)).toBe(0);
  });
});
