import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { observeViewportSize, screenScale } from "../screenScale.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";

const width = Object.getOwnPropertyDescriptor(window, "innerWidth");
const height = Object.getOwnPropertyDescriptor(window, "innerHeight");

function size(w: number, h: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: w });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: h });
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  if (width) Object.defineProperty(window, "innerWidth", width);
  else Reflect.deleteProperty(window, "innerWidth");
  if (height) Object.defineProperty(window, "innerHeight", height);
  else Reflect.deleteProperty(window, "innerHeight");
});

describe("screenScale", () => {
  it.each([
    [390, 844, 1], [844, 390, 1], [1366, 768, 1], [1920, 1080, 1],
    [2560, 1440, 4 / 3], [3440, 1440, 4 / 3], [3840, 2160, 2],
    [5120, 2160, 2], [3840, 900, 1],
  ])("scales %i×%i by the tighter axis", (w, h, scale) => {
    size(w, h);
    expect(screenScale()).toBeCloseTo(scale);
  });

  it("measures immediately, on resize and visible resume, and releases both listeners", () => {
    const measure = vi.fn();
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    const stop = observeViewportSize(measure);
    expect(measure).toHaveBeenCalledTimes(1);
    window.dispatchEvent(new Event("resize"));
    expect(measure).toHaveBeenCalledTimes(2);
    hidden.mockReturnValue(true);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(measure).toHaveBeenCalledTimes(2);
    hidden.mockReturnValue(false);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(measure).toHaveBeenCalledTimes(3);
    stop();
    window.dispatchEvent(new Event("resize"));
    document.dispatchEvent(new Event("visibilitychange"));
    expect(measure).toHaveBeenCalledTimes(3);
  });

  it("refreshes both responsive modes on visible resume without a resize event", () => {
    size(1920, 1080);
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    const { result } = renderHook(() => ({
      compact: useIsCompactHeight(), mobile: useIsMobile(), custom: useIsMobile(820),
    }));
    expect(result.current).toEqual({ compact: false, mobile: false, custom: false });
    hidden.mockReturnValue(true);
    size(844, 390);
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    expect(result.current).toEqual({ compact: false, mobile: false, custom: false });
    hidden.mockReturnValue(false);
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    expect(result.current).toEqual({ compact: true, mobile: true, custom: false });
    size(390, 844);
    act(() => window.dispatchEvent(new Event("resize")));
    expect(result.current).toEqual({ compact: false, mobile: true, custom: true });
  });
});
