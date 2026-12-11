import { act, cleanup, render } from "@testing-library/react";
import { StrictMode, type CSSProperties, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DeathShatter } from "../DeathShatter.tsx";
import { MillRevealAnimation, type MillCard } from "../MillRevealAnimation.tsx";
import { RippleRevealAnimation } from "../RippleRevealAnimation.tsx";

const playback = vi.hoisted(() => ({ completions: [] as Array<(() => void) | undefined> }));

vi.mock("framer-motion", async () => {
  // This hoisted factory runs before the file's React imports initialize.
  const { createElement } = await import("react");
  function MotionDiv({ children, onAnimationComplete, style }: {
    children?: ReactNode;
    onAnimationComplete?: () => void;
    style?: CSSProperties;
  }) {
    if (style?.position === "fixed") playback.completions.push(onAnimationComplete);
    return createElement("div", null, children);
  }
  return { motion: { div: MotionDiv } };
});

// Unknown card backs need no invented card text or image lookup.
const CARDS: MillCard[] = [
  { objectId: 70, snapshot: null, colors: [] },
  { objectId: 71, snapshot: null, colors: [] },
];
const POSITION = { x: 40, y: 60, width: 63, height: 88 };
const POINT = { x: 0, y: 0 };

function effect(kind: string, onComplete: () => void, timeScale = 1) {
  switch (kind) {
    case "DeathShatter":
      return <DeathShatter position={POSITION} image={document.createElement("img")} timeScale={timeScale} onComplete={onComplete} />;
    case "MillRevealAnimation":
      return <MillRevealAnimation cards={CARDS} timing={{ index: 0, size: CARDS.length, stepMs: 400 }} from={POINT} to={POINT} timeScale={timeScale} onComplete={onComplete} />;
    case "RippleRevealAnimation":
      return <RippleRevealAnimation cards={CARDS} from={POINT} timeScale={timeScale} onComplete={onComplete} />;
    default:
      throw new Error(`Unknown effect: ${kind}`);
  }
}

function finalCardCompletion(kind: string) {
  if (kind === "DeathShatter") return undefined;
  expect(playback.completions).toHaveLength(CARDS.length);
  expect(playback.completions[0]).toBeUndefined();
  const complete = playback.completions.at(-1);
  expect(complete).toBeTypeOf("function");
  return complete!;
}

function visibility(hidden: boolean) {
  vi.spyOn(document, "hidden", "get").mockReturnValue(hidden);
  act(() => document.dispatchEvent(new Event("visibilitychange")));
}

beforeEach(() => {
  vi.useFakeTimers();
  playback.completions.length = 0;
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ drawImage: vi.fn() } as never);
  // No paints: completion must not rely on a frame or motion callback.
  vi.stubGlobal("requestAnimationFrame", vi.fn(() => 1));
  vi.stubGlobal("cancelAnimationFrame", vi.fn());
});

afterEach(() => {
  cleanup();
  vi.clearAllTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe.each(["DeathShatter", "MillRevealAnimation", "RippleRevealAnimation"])("%s hidden-tab completion", (kind) => {
  it("finishes synchronously when the tab becomes hidden without advancing time", () => {
    const onComplete = vi.fn();
    render(effect(kind, onComplete));
    const complete = finalCardCompletion(kind);
    expect(onComplete).not.toHaveBeenCalled();

    visibility(false);
    expect(onComplete).not.toHaveBeenCalled();
    visibility(true);
    expect(onComplete).toHaveBeenCalledTimes(1);

    visibility(false);
    visibility(true);
    act(() => {
      complete?.();
      vi.advanceTimersByTime(5000);
    });
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("finishes on mount when the tab is already hidden", () => {
    visibility(true);
    const onComplete = vi.fn();
    render(effect(kind, onComplete));
    expect(onComplete).toHaveBeenCalledTimes(1);
    act(() => vi.advanceTimersByTime(5000));
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("finishes once on a hidden mount under StrictMode's effect replay", () => {
    visibility(true);
    const onComplete = vi.fn();
    render(<StrictMode>{effect(kind, onComplete)}</StrictMode>);
    act(() => vi.advanceTimersByTime(5000));
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("finishes at once at speed 0 in a visible tab, with no paint or timer", () => {
    const onComplete = vi.fn();
    render(effect(kind, onComplete, 0));
    expect(onComplete).toHaveBeenCalledTimes(1);
    act(() => vi.advanceTimersByTime(5000));
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("never completes after unmount, even from a late motion callback", () => {
    const onComplete = vi.fn();
    const { unmount } = render(effect(kind, onComplete));
    const complete = finalCardCompletion(kind);
    unmount();

    visibility(true);
    act(() => {
      complete?.();
      vi.advanceTimersByTime(5000);
    });
    expect(onComplete).not.toHaveBeenCalled();
  });

  it("keeps its safety timeout and ignores visibility after it completes", () => {
    const onComplete = vi.fn();
    render(effect(kind, onComplete));
    act(() => vi.advanceTimersByTime(5000));
    expect(onComplete).toHaveBeenCalledTimes(1);
    visibility(true);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("uses the latest callback if props change before the tab becomes hidden", () => {
    const original = vi.fn();
    const latest = vi.fn();
    const { rerender } = render(effect(kind, original));
    rerender(effect(kind, latest));

    visibility(true);
    expect(original).not.toHaveBeenCalled();
    expect(latest).toHaveBeenCalledTimes(1);
  });
});

describe.each(["MillRevealAnimation", "RippleRevealAnimation"])("%s visible completion", (kind) => {
  it("finishes on the final card's Motion callback before the safety deadline and ignores late callbacks after unmount", () => {
    const onComplete = vi.fn();
    const { unmount } = render(effect(kind, onComplete));
    const complete = finalCardCompletion(kind)!;
    expect(onComplete).not.toHaveBeenCalled();

    act(() => complete());
    expect(onComplete).toHaveBeenCalledTimes(1);
    visibility(true);
    act(() => complete());
    expect(onComplete).toHaveBeenCalledTimes(1);
    unmount();
    act(() => {
      complete();
      vi.advanceTimersByTime(5000);
    });
    expect(onComplete).toHaveBeenCalledTimes(1);
  });
});
