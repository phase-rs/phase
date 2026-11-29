import { act, cleanup, render } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { BatchTiming } from "../../../animation/batchTiming.ts";
import { type MillCard, MillRevealAnimation } from "../MillRevealAnimation.tsx";

interface CardMotion {
  children?: ReactNode;
  transition?: { duration: number; delay: number; times: number[] };
}

/** Every motion.div transition, recorded instead of animated. */
const motions = vi.hoisted(() => ({ cards: [] as CardMotion[] }));

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  // The factory is hoisted above this file's imports, so React can only be
  // reached through a dynamic import here.
  const { createElement } = await import("react");
  function MockMotionDiv(props: CardMotion) {
    motions.cards.push(props);
    return createElement("div", null, props.children);
  }
  return { ...actual, motion: { div: MockMotionDiv } };
});

vi.mock("../ResolvedAnimationImage.tsx", () => ({
  ResolvedAnimationImage: () => null,
}));

const CARD: MillCard = {
  objectId: 70,
  snapshot: { objectId: 70, cardName: "Milled", faceIndex: 0, isToken: false },
  colors: [],
};

function reveal(timing: BatchTiming) {
  const onComplete = vi.fn();
  render(
    <MillRevealAnimation
      cards={[CARD]}
      timing={timing}
      from={{ x: 0, y: 0 }}
      to={{ x: 100, y: 100 }}
      onComplete={onComplete}
    />,
  );
  return onComplete;
}

function delays(): number[] {
  return motions.cards.map((motion) => motion.transition!.delay);
}

beforeEach(() => {
  vi.useFakeTimers();
  motions.cards.length = 0;
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("MillRevealAnimation batch timing", () => {
  it("compresses a large mill's last card into the step's first half", () => {
    reveal({ index: 23, size: 24, stepMs: 400 });

    // 200 ms into the step, not the 1840 ms an unbounded 80 ms stagger gives.
    expect(delays()[0]).toBeCloseTo(0.2, 8);
    expect(delays()[1]).toBeCloseTo(0.2, 8);
    // And it lands by the step's end.
    expect(motions.cards[0]?.transition?.duration).toBeCloseTo(0.2, 8);
  });

  it("keeps a lone card's flight as it was", () => {
    reveal({ index: 0, size: 1, stepMs: 400 });

    expect(motions.cards[0]?.transition?.duration).toBe(0.35);
  });

  it("keeps its place in the step when presented after waiting 120 ms", () => {
    reveal({ index: 11, size: 24, stepMs: 400, elapsedMs: 120 });

    // Its turn (about 96 ms) has passed: it leaves at once, ahead of the last
    // card's 200 ms departure, and still lands by the step's end.
    const { delay, duration } = motions.cards[0]!.transition!;
    expect(delay).toBe(0);
    expect(duration).toBeCloseTo(0.28, 8);
  });

  it("waits only the rest of its turn when that has not passed", () => {
    reveal({ index: 23, size: 24, stepMs: 400, elapsedMs: 120 });

    const { delay, duration } = motions.cards[0]!.transition!;
    expect(delay).toBeCloseTo(0.08, 8);
    expect(duration).toBeCloseTo(0.2, 8);
  });

  it.each([40, 0])("lands inside a %i ms step", (stepMs) => {
    reveal({ index: 23, size: 24, stepMs });

    const { delay, duration } = motions.cards[0]!.transition!;
    expect(delay + duration).toBeCloseTo(stepMs / 1000, 8);
  });

  it("places each card by its own index in the batch", () => {
    reveal({ index: 11, size: 24, stepMs: 400 });

    // 11 gaps of 200 / 23 ms each.
    expect(delays()[0]).toBeCloseTo((11 * 200) / 23 / 1000, 8);
  });

  it("leaves a small batch on the same stagger as before", () => {
    reveal({ index: 2, size: 3, stepMs: 400 });

    expect(delays()).toEqual([0.16, 0.16]);
  });

  it("finishes the safety deadline at the compressed delay, not the raw index stagger", () => {
    const onComplete = reveal({ index: 23, size: 24, stepMs: 400 });

    // 200 ms delay + 200 ms flight + 500 ms buffer, plus rounding slack.
    act(() => {
      vi.advanceTimersByTime(899);
    });
    expect(onComplete).not.toHaveBeenCalled();

    act(() => {
      vi.advanceTimersByTime(2);
    });
    expect(onComplete).toHaveBeenCalledTimes(1);
  });
});
