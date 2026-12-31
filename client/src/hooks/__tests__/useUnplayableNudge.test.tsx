import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { UNPLAYABLE_ROSE_MS, UNPLAYABLE_ROSE_SHADOW } from "../../animation/unplayableCard.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUnplayableNudge } from "../useUnplayableNudge.ts";

const initialSpeed = usePreferencesStore.getState().animationSpeedMultiplier;
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  usePreferencesStore.setState({ animationSpeedMultiplier: initialSpeed });
});

describe("useUnplayableNudge", () => {
  it("restores the full rose edge on a second press and retires only that press's fade", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const { result } = renderHook(() => useUnplayableNudge());
    act(() => result.current.nudge(null));
    const edge = result.current.roseShadow as Exclude<typeof result.current.roseShadow, "">;
    const glowAlpha = () => Number(/rgba\(\s*232,\s*160,\s*168,\s*([\d.]+)\)$/.exec(edge.get())?.[1]);
    expect(edge.get()).toBe(UNPLAYABLE_ROSE_SHADOW);
    await waitFor(() => expect(glowAlpha()).toBeLessThan(0.4));
    expect(result.current.rose).toBe(true);

    act(() => result.current.nudge(null));
    expect(edge.get()).toBe(UNPLAYABLE_ROSE_SHADOW);
    // Once the new edge begins fading, the first press's 900ms hold has expired.
    await waitFor(() => expect(glowAlpha()).toBeLessThan(0.4));
    expect(result.current.rose).toBe(true);
    await waitFor(() => expect(result.current.rose).toBe(false));
  });

  it("still retires the cue when the card stops painting the edge mid-fade", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const { result } = renderHook(() => useUnplayableNudge());
    act(() => result.current.nudge(null));
    const edge = result.current.roseShadow as Exclude<typeof result.current.roseShadow, "">;
    const stopPainting = edge.on("change", () => {});
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 100)); });
    stopPainting();
    await waitFor(() => expect(result.current.rose).toBe(false), { timeout: 2000 });
  });

  it("holds a full static edge until the original 900ms cut at zero speed", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    vi.useFakeTimers();
    const { result } = renderHook(() => useUnplayableNudge());
    act(() => result.current.nudge(null));
    act(() => vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS - 1));
    expect(result.current.rose).toBe(true);
    expect(result.current.roseShadow).toBe("");
    act(() => vi.advanceTimersByTime(1));
    expect(result.current.rose).toBe(false);
  });
});
