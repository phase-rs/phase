import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { UNPLAYABLE_ROSE_FADE_CLICK, UNPLAYABLE_ROSE_MS } from "../../animation/unplayableCard.ts";
import { useUnplayableNudge } from "../useUnplayableNudge.ts";

afterEach(() => vi.useRealTimers());

function cardWithFade() {
  const card = document.createElement("div");
  const fade = { animationName: "rose-edge-fade-click", currentTime: 600 };
  Object.defineProperty(card, "getAnimations", { value: () => [fade] });
  Object.defineProperty(card, "animate", { value: () => ({ finished: Promise.resolve(), cancel: () => {} }) });
  return { card, fade };
}

describe("useUnplayableNudge", () => {
  it("fades out only for the click's own hold, ending at the old cut", () => {
    expect(UNPLAYABLE_ROSE_FADE_CLICK).toContain("--rose-fade-delay:560ms");
    expect(UNPLAYABLE_ROSE_MS).toBe(900);
    const { result } = renderHook(() => useUnplayableNudge());
    expect(result.current.roseFade).toBe(UNPLAYABLE_ROSE_FADE_CLICK);
  });

  it("starts the fade again when a second click lands inside the first hold", () => {
    vi.useFakeTimers();
    const { result } = renderHook(() => useUnplayableNudge());
    const { card, fade } = cardWithFade();
    act(() => result.current.nudge(card));
    expect(fade.currentTime).toBe(0);
    fade.currentTime = 600;
    act(() => { vi.advanceTimersByTime(500); });
    act(() => result.current.nudge(card));
    expect(fade.currentTime).toBe(0);
    // The hold runs the full length again from the second click.
    act(() => { vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS - 1); });
    expect(result.current.rose).toBe(true);
    act(() => { vi.advanceTimersByTime(1); });
    expect(result.current.rose).toBe(false);
  });
});
