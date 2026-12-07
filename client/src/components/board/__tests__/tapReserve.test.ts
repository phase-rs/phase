import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { permanentTapAngle, tapRestOverhang, tapRestOverhangCss } from "../tapGeometry.ts";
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
