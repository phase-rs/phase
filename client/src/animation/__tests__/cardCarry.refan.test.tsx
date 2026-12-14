import { cleanup, renderHook, waitFor } from "@testing-library/react";
import type * as FramerMotion from "framer-motion";
import { afterEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useCardCarry } from "../cardCarry.ts";

const animateMock = vi.hoisted(() => vi.fn((
  _value: unknown, _target: number, _options: { duration: number; delay: number },
) => ({ stop: vi.fn() })));

vi.mock("framer-motion", async (original) => ({
  ...await original<typeof FramerMotion>(),
  animate: animateMock,
}));

afterEach(() => {
  cleanup();
  animateMock.mockClear();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

describe("carry re-fan", () => {
  it("tweens the resting composed angle with the hand's stagger and speed", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    const { rerender } = renderHook(({ angle }) => useCardCarry(angle, 0.09), {
      initialProps: { angle: 4 },
    });
    expect(animateMock).not.toHaveBeenCalled();
    rerender({ angle: -8 });
    const [, target, timing] = animateMock.mock.calls[0];
    expect(target).toBe(-8);
    expect(timing).toMatchObject({ duration: 0.5, delay: 0.18 });
  });

  it("eases to a new angle while a released card is still settling", () => {
    const { result, rerender } = renderHook(({ angle }) => useCardCarry(angle), {
      initialProps: { angle: 0 },
    });
    result.current.begin(null);
    result.current.release();
    animateMock.mockClear();
    rerender({ angle: 12 });
    expect(animateMock).toHaveBeenCalledWith(
      expect.anything(), 12, expect.objectContaining({ ease: "easeInOut" }),
    );
  });

  it("takes the new angle immediately when an existing veil hides the re-fan", async () => {
    const { result, rerender } = renderHook(({ angle }) => useCardCarry(angle, 0, 0), {
      initialProps: { angle: -3 },
    });
    rerender({ angle: 9 });
    expect(animateMock).not.toHaveBeenCalled();
    await waitFor(() => expect(result.current.transform.get()).toContain("rotate(9deg)"));
  });
});
