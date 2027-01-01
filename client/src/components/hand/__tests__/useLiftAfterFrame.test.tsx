import { act, renderHook } from "@testing-library/react";
import { frame } from "framer-motion";
import { afterEach, describe, expect, it } from "vitest";

import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useLiftAfterFrame } from "../handFanPresentation.ts";

const drawn = () => act(() => new Promise<void>((resolve) => { frame.postRender(() => resolve()); }));

describe("useLiftAfterFrame", () => {
  const { animationSpeedMultiplier } = usePreferencesStore.getState();
  afterEach(() => usePreferencesStore.setState({ animationSpeedMultiplier }));

  it("rises and settles only after the frame that shows the rest", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const { result, rerender } = renderHook(({ resting }) => useLiftAfterFrame(resting), { initialProps: { resting: false } });
    rerender({ resting: true });
    expect(result.current).toBe(false);
    await drawn();
    expect(result.current).toBe(true);
    rerender({ resting: false });
    expect(result.current).toBe(true);
    await drawn();
    expect(result.current).toBe(false);
  });

  it("forgets a rest that ended within the frame", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const { result, rerender } = renderHook(({ resting }) => useLiftAfterFrame(resting), { initialProps: { resting: false } });
    rerender({ resting: true });
    rerender({ resting: false });
    await drawn();
    expect(result.current).toBe(false);
  });

  it("follows at once with animations off", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const { result, rerender } = renderHook(({ resting }) => useLiftAfterFrame(resting), { initialProps: { resting: false } });
    rerender({ resting: true });
    expect(result.current).toBe(true);
  });
});
