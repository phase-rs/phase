import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useUiStore } from "../../stores/uiStore.ts";
import { useCardCarry } from "../cardCarry.ts";

const returns = vi.hoisted(() => ({ paused: false, completions: [] as (() => void)[] }));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return {
    ...actual,
    animate: (...args: unknown[]) => {
      const options = args[2] as { stiffness?: number } | undefined;
      if (returns.paused && args[1] === 0 && (options?.stiffness === 180 || options?.stiffness === 340)) {
        return new Promise<void>((resolve) => {
          returns.completions.push(() => resolve());
        });
      }
      return Reflect.apply(actual.animate, undefined, args);
    },
  };
});

afterEach(() => {
  cleanup();
  returns.paused = false;
  returns.completions.length = 0;
});

describe("card carry", () => {
  it("lifts and straightens a fanned face, then releases its hold at the exact resting pose", async () => {
    const { result } = renderHook(() => useCardCarry(-13));
    const carry = result.current;
    const rest = carry.transform.get();
    act(() => {
      carry.begin({ centerX: 100, centerY: 200 });
      carry.sample({ x: 10, y: -10 }, { x: 110, y: 190 });
      carry.holdForReturn();
    });
    await waitFor(() => expect(carry.transform.get()).toContain("rotate(0deg) scale(1.21)"));
    expect(useUiStore.getState().cardCarrySettleOwners.size).toBe(1);

    act(carry.release);
    await waitFor(() => {
      expect(carry.transform.get()).toBe(rest);
      expect(useUiStore.getState().cardCarrySettleOwners.size).toBe(0);
    }, { timeout: 2000 });
  });

  it("stays upright while its slot changes under it, and settles at the new angle", async () => {
    const { result, rerender } = renderHook(({ rotation }) => useCardCarry(rotation), { initialProps: { rotation: -12 } });
    act(() => result.current.begin({ centerX: 100, centerY: 200 }));
    await waitFor(() => expect(result.current.transform.get()).toContain("rotate(0deg) scale(1.21)"));
    const tilts: number[] = [];
    const stop = result.current.transform.on("change", (pose) => tilts.push(Number(/rotate\(([-\d.]+)deg\)/.exec(pose)![1])));
    rerender({ rotation: 9 });
    await act(() => new Promise<void>((resolve) => { setTimeout(resolve, 100); }));
    stop();
    expect(Math.max(0, ...tilts.map(Math.abs))).toBeLessThan(0.5);
    act(() => result.current.release());
    await waitFor(() => expect(result.current.transform.get()).toContain("rotate(9deg) scale(1)"), { timeout: 2000 });
  });

  it("trails a pointer sample and rolls oppositely on either side of the grip center", async () => {
    const above = renderHook(() => useCardCarry()).result.current;
    const below = renderHook(() => useCardCarry()).result.current;
    const abovePoses: string[] = [];
    const belowPoses: string[] = [];
    const stopAbove = above.transform.on("change", (pose) => abovePoses.push(pose));
    const stopBelow = below.transform.on("change", (pose) => belowPoses.push(pose));
    try {
      act(() => {
        for (const [carry, y] of [[above, 180], [below, 220]] as const) {
          carry.begin({ centerX: 100, centerY: 200 });
          carry.sample({ x: 0, y: 0 }, { x: 100, y });
          carry.sample({ x: 120, y: -80 });
        }
      });
      await waitFor(() => {
        expect(abovePoses).toContainEqual(expect.stringMatching(/translate3d\(-[\d.]+px, [\d.]+px/));
        expect(abovePoses).toContainEqual(expect.stringMatching(/rotate\(-[\d.]+deg\)/));
        // Any non-zero positive roll: a long frame on a loaded machine keeps the peak under 1deg.
        expect(belowPoses).toContainEqual(expect.stringMatching(/rotate\((?=[\d.]*[1-9])[\d.]+deg\)/));
      });
    } finally {
      stopAbove();
      stopBelow();
    }
  });

  it("keeps the new return held until its own final Motion spring completes", async () => {
    returns.paused = true;
    const { result } = renderHook(() => useCardCarry(-13));
    act(() => {
      result.current.begin(null);
      result.current.release();
    });
    const first = returns.completions.splice(0);
    act(() => {
      result.current.begin(null);
      result.current.release();
    });

    await act(async () => { first.forEach((finish) => finish()); });
    expect(useUiStore.getState().cardCarrySettleOwners.size).toBe(1);
    const last = returns.completions.pop();
    await act(async () => { returns.completions.forEach((finish) => finish()); });
    expect(useUiStore.getState().cardCarrySettleOwners.size).toBe(1);
    await act(async () => { last?.(); });
    expect(useUiStore.getState().cardCarrySettleOwners.size).toBe(0);
  });
});
