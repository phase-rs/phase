import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { permanentTapAngle, tapRestOverhang, tapRestOverhangCss, tapRestOverhangFixedPx } from "../tapGeometry.ts";
import { useHeldTapIds } from "../useTiltHold.ts";

const ART_CROP_ASPECT = 4 / 3;

describe("tap tilt reserve", () => {
  it("tilts 8 degrees in the Arena style at every height, and keeps the classic turn", () => {
    expect(permanentTapAngle(false, "mtga")).toBe(8);
    expect(permanentTapAngle(true, "mtga")).toBe(8);
    expect(permanentTapAngle(false, "classic")).toBe(90);
    expect(permanentTapAngle(true, "classic")).toBe(12);
  });

  it("reserves width but no height for a small tilt, so cards do not shrink for it", () => {
    expect(tapRestOverhang(ART_CROP_ASPECT, 8).block).toBe(0);
    expect(tapRestOverhang(ART_CROP_ASPECT, 8).inline).toBeGreaterThan(0);
    expect(tapRestOverhangCss("--art-crop", 8, 1).block).toBe("0px");
  });

  it("still reserves height for a quarter turn", () => {
    expect(tapRestOverhang(ART_CROP_ASPECT, 90).block).toBeGreaterThan(0);
    expect(tapRestOverhangCss("--art-crop", 90, 1).block).not.toBe("0px");
  });
});

/** The number a CSS length expression of ours resolves to, for a face `width` x `height` at a 16px font. */
function resolveCss(css: string, width: number, height: number): number {
  const js = css
    .replace(/var\(--[a-z-]+-w\)/g, `${width}`)
    .replace(/var\(--[a-z-]+-h\)/g, `${height}`)
    .replace(/([\d.]+)em/g, "($1 * 16)")
    .replace(/([\d.]+)(rad|px)/g, "$1")
    .replace(/calc\(/g, "(")
    .replace(/(sin|cos|atan2|min|max)\(/g, "Math.$1(");
  return Number(Function(`return ${js};`)());
}

describe("one projection for the size solve and the drawn margin", () => {
  it.each([
    ["--art-crop", 4 / 3, 8], ["--art-crop", 4 / 3, 90], ["--card", 5 / 7, 8], ["--card", 5 / 7, 90],
  ] as const)("%s face at %f and %i degrees", (face, aspect, angle) => {
    for (const height of [80, 150, 300]) {
      const solved = tapRestOverhang(aspect, angle).inline * height + tapRestOverhangFixedPx(face === "--art-crop", aspect, angle);
      const drawn = resolveCss(tapRestOverhangCss(face, angle, 1).inline, aspect * height, height);
      expect(Math.abs(solved - drawn), `${height}px: solved ${solved}, drawn ${drawn}`).toBeLessThan(0.1);
    }
  });
});

describe("useHeldTapIds", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("counts both cards when one untaps and another taps inside the hold", () => {
    vi.useFakeTimers();
    const { result, rerender } = renderHook(({ ids }) => useHeldTapIds(ids), { initialProps: { ids: [1] } });
    rerender({ ids: [] });
    rerender({ ids: [12] });
    expect([...result.current].sort((a, b) => a - b)).toEqual([1, 12]);
    act(() => vi.advanceTimersByTime(1000));
    expect(result.current).toEqual([12]);
  });
});
