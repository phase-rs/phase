import { useRef } from "react";
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from "vitest";

import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import {
  ARROW_GROW_EASING,
  ARROW_GROW_MS,
  ARROW_GROW_RETIRE_MS,
  ARROW_GROW_STAGGER_MS,
  useArrowGrowth,
  useArrowMotionScale,
} from "../useArrowGrowth.ts";

const SVG_NS = "http://www.w3.org/2000/svg";

function buildContainer(keys: readonly string[]): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  for (const key of keys) {
    for (const attribute of ["data-arrow-line", "data-arrow-under"]) {
      const path = document.createElementNS(SVG_NS, "path");
      path.setAttribute("data-arrow-grow", key);
      path.setAttribute(attribute, "");
      svg.append(path);
    }
  }
  document.body.append(svg);
  return svg;
}

describe("useArrowGrowth", () => {
  let animate: MockInstance<Element["animate"]>;
  const cancel = vi.fn();

  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(0));
    useGameStore.setState((state) => ({
      gameSessionGeneration: state.gameSessionGeneration + 1,
    }));
    cancel.mockClear();
    animate = vi.spyOn(Element.prototype, "animate").mockImplementation(
      () => ({ cancel }) as unknown as Animation,
    );
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
    document.body.innerHTML = "";
  });

  function render(keys: () => readonly string[], enabled = true) {
    const svg = buildContainer(["a", "b", "c"]);
    return {
      container: svg,
      ...renderHook(() => {
        const ref = useRef<SVGSVGElement | null>(svg);
        const scale = useArrowMotionScale();
        return useArrowGrowth(ref, keys(), enabled ? scale : 0);
      }),
    };
  }

  it("never grows arrows that were already on the board when the session loaded", () => {
    const keys = ["a"];
    const { result } = render(() => keys);
    expect(animate).not.toHaveBeenCalled();
    expect(result.current.size).toBe(0);
  });

  it("grows a newly declared arrow once and never replays it on a re-render", () => {
    let keys: string[] = [];
    const { result, rerender } = render(() => keys);

    keys = ["a"];
    rerender();

    expect(result.current.has("a")).toBe(true);
    const firstCalls = animate.mock.calls.length;
    expect(firstCalls).toBe(2);
    for (const [, options] of animate.mock.calls) {
      expect(options).toMatchObject({
        duration: ARROW_GROW_MS,
        delay: 0,
        easing: ARROW_GROW_EASING,
        fill: "backwards",
      });
    }

    rerender();
    rerender();
    expect(animate.mock.calls.length).toBe(firstCalls);

    act(() => {
      vi.advanceTimersByTime(ARROW_GROW_MS);
    });
    rerender();
    expect(result.current.size).toBe(0);
    expect(animate.mock.calls.length).toBe(firstCalls);
  });

  it("staggers a batch of new arrows 90 ms apart", () => {
    let keys: string[] = [];
    const { rerender } = render(() => keys);
    keys = ["b", "c"];
    rerender();

    const delays = (animate.mock.calls as unknown[][]).map(
      (call) => (call[1] as KeyframeAnimationOptions).delay,
    );
    expect(delays).toEqual([0, 0, ARROW_GROW_STAGGER_MS, ARROW_GROW_STAGGER_MS]);
  });

  it("draws a new batch immediately at zero and stretches a later batch at double duration", () => {
    const prior = usePreferencesStore.getState().animationSpeedMultiplier;
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      let keys: string[] = [];
      const { result, rerender } = render(() => keys);
      keys = ["a"];
      rerender();
      expect(result.current.size).toBe(0);
      expect(animate).not.toHaveBeenCalled();
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 2 }));
      keys = ["a", "b", "c"];
      rerender();
      expect(animate.mock.calls.at(-1)?.[1]).toMatchObject({
        duration: ARROW_GROW_MS * 2, delay: ARROW_GROW_STAGGER_MS * 2,
      });
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 0 }));
      expect(result.current.size).toBe(0);
      expect(cancel).toHaveBeenCalledTimes(animate.mock.calls.length);
    } finally {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: prior }));
    }
  });

  it("honors a faster animation setting below 1 for combat arrows", () => {
    const prior = usePreferencesStore.getState().animationSpeedMultiplier;
    try {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 0.5 }));
      let keys: string[] = [];
      const { result, rerender } = render(() => keys);
      keys = ["a"];
      rerender();
      expect(animate).toHaveBeenCalledTimes(2);
      for (const [, options] of animate.mock.calls) {
        expect(options).toMatchObject({ duration: ARROW_GROW_MS * 0.5, delay: 0 });
      }
      expect(result.current.has("a")).toBe(true);
      act(() => { vi.advanceTimersByTime(ARROW_GROW_MS * 0.5); });
      rerender();
      expect(result.current.has("a")).toBe(false);
    } finally {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: prior }));
    }
  });

  it("does not accelerate the emphasis for a large declaration", () => {
    const keys = Array.from({ length: 10 }, (_, index) => `k${index}`);
    const svg = buildContainer(keys);
    let declared: string[] = [];
    const { result, rerender } = renderHook(() => {
      const ref = useRef<SVGSVGElement | null>(svg);
      return useArrowGrowth(ref, declared, 1);
    });

    declared = keys;
    rerender();

    const delays = (animate.mock.calls as unknown[][]).map(
      (call) => (call[1] as KeyframeAnimationOptions).delay,
    );
    expect(delays).toEqual(keys.flatMap((_, i) => [i * ARROW_GROW_STAGGER_MS, i * ARROW_GROW_STAGGER_MS]));
    expect(result.current.size).toBe(keys.length);
  });

  it("does not grow declarations carried across a session generation change", () => {
    const keys = ["a"];
    const { result } = render(() => keys);
    expect(result.current.size).toBe(0);
    expect(animate).not.toHaveBeenCalled();

    act(() => {
      useGameStore.setState((state) => ({
        gameSessionGeneration: state.gameSessionGeneration + 1,
      }));
    });

    expect(result.current.size).toBe(0);
    expect(animate).not.toHaveBeenCalled();
  });

  it("does not grow anything under reduced motion", () => {
    let keys: string[] = [];
    const { rerender } = render(() => keys, false);
    keys = ["a"];
    rerender();
    expect(animate).not.toHaveBeenCalled();
  });

  it("grows the same declaration again after it has left the board", () => {
    let keys: string[] = [];
    const { result, rerender } = render(() => keys);

    keys = ["a"];
    rerender();
    expect(result.current.has("a")).toBe(true);
    const firstCalls = animate.mock.calls.length;

    act(() => {
      vi.advanceTimersByTime(ARROW_GROW_MS);
    });
    rerender();
    expect(result.current.size).toBe(0);

    // The declaration ends (combat over).
    keys = [];
    rerender();
    act(() => {
      vi.advanceTimersByTime(ARROW_GROW_RETIRE_MS + 1);
    });

    // A later combat declares the same attacker -> player pair again.
    keys = ["a"];
    rerender();
    expect(result.current.has("a")).toBe(true);
    expect(animate.mock.calls.length).toBe(firstCalls + 2);
  });

  it("does not restart growth when a key is only briefly re-measured", () => {
    let keys: string[] = [];
    const { result, rerender } = render(() => keys);

    keys = ["a"];
    rerender();
    act(() => {
      vi.advanceTimersByTime(ARROW_GROW_MS);
    });
    rerender();
    const firstCalls = animate.mock.calls.length;

    // Between anchors both layers can be empty for a frame or two.
    keys = [];
    rerender();
    act(() => {
      vi.advanceTimersByTime(100);
    });
    keys = ["a"];
    rerender();

    expect(result.current.has("a")).toBe(false);
    expect(animate.mock.calls.length).toBe(firstCalls);
  });

  it("animates a key only after its path mounts", () => {
    const svg = document.createElementNS(SVG_NS, "svg");
    document.body.append(svg);
    let keys: string[] = [];
    const { result, rerender } = renderHook(() => {
      const ref = useRef<SVGSVGElement | null>(svg);
      return useArrowGrowth(ref, keys, 1);
    });

    // Declared before the layer can measure/draw it.
    keys = ["a"];
    rerender();
    expect(animate).not.toHaveBeenCalled();

    // The anchor may take many frames to appear. The growth clock starts when
    // the path mounts, so a late measurement still animates.
    act(() => {
      vi.advanceTimersByTime(5000);
    });
    expect(result.current.has("a")).toBe(true);
    expect(animate).not.toHaveBeenCalled();

    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("data-arrow-grow", "a");
    svg.append(path);
    rerender();

    expect(animate).toHaveBeenCalledTimes(1);
  });

  it("drops a growth still queued for a late anchor when reduced motion turns on", () => {
    const svg = document.createElementNS(SVG_NS, "svg");
    document.body.append(svg);
    let keys: string[] = [];
    let enabled = true;
    const { result, rerender } = renderHook(() => {
      const ref = useRef<SVGSVGElement | null>(svg);
      return useArrowGrowth(ref, keys, enabled ? 1 : 0);
    });

    // Declared while its path cannot be measured yet: the growth is queued.
    keys = ["a"];
    rerender();
    expect(result.current.has("a")).toBe(true);
    expect(animate).not.toHaveBeenCalled();

    // Reduced motion comes on while that growth is still pending.
    enabled = false;
    rerender();
    expect(result.current.size).toBe(0);

    // The anchor appears later. The queued growth must not resurrect.
    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("data-arrow-grow", "a");
    svg.append(path);
    rerender();

    expect(animate).not.toHaveBeenCalled();
    expect(result.current.size).toBe(0);

    // Turning motion back on must not grow an arrow that is already drawn.
    enabled = true;
    rerender();
    expect(animate).not.toHaveBeenCalled();
  });
});
