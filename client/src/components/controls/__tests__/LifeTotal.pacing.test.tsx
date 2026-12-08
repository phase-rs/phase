import { act, cleanup, render, screen } from "@testing-library/react";
import type { CSSProperties, ReactNode } from "react";
import type * as FramerMotion from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { lifeChangeImpactDelayMs, type StepEffect } from "../../../animation/types.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { LifeTotal } from "../LifeTotal.tsx";

interface LifeMotion {
  children?: ReactNode;
  initial?: unknown;
  transition?: { duration: number };
  style?: CSSProperties;
  className?: string;
  title?: string;
  "aria-label"?: string;
}

const motionState = vi.hoisted(() => ({ reduced: false, totals: [] as LifeMotion[] }));

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof FramerMotion>();
  // This hoisted factory runs before the file's React imports initialize.
  const { createElement } = await import("react");
  function MotionSpan({ children, initial, transition, ...props }: LifeMotion) {
    motionState.totals.push({ initial, transition });
    return createElement("span", props, children);
  }
  return { ...actual, useReducedMotion: () => motionState.reduced, motion: { ...actual.motion, span: MotionSpan } };
});

const preferences = usePreferencesStore.getState();

beforeEach(() => {
  vi.useFakeTimers();
  motionState.reduced = false;
  motionState.totals.length = 0;
  useGameStore.setState({ gameState: buildGameState() });
  useAnimationStore.setState({ activeStep: null, pace: null, displayedLife: null });
  usePreferencesStore.setState({
    animationSpeedMultiplier: 1,
    pacingMultipliers: { ...preferences.pacingMultipliers, effects: 1 },
  });
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  usePreferencesStore.setState(preferences);
  vi.clearAllTimers();
  vi.useRealTimers();
});

function lifeChange() {
  act(() => useAnimationStore.setState({
    activeStep: {
      duration: 300,
      snapshotSeq: 1,
      effects: [{ event: { type: "LifeChanged", data: { player_id: 0, amount: -3 } }, duration: 300 }],
    },
  }));
}

function delayedDamage() {
  const lifeEffect: StepEffect = {
    event: { type: "LifeChanged", data: { player_id: 0, amount: -3 } },
    duration: 500,
  };
  const effects: StepEffect[] = [
    {
      event: {
        type: "DamageDealt",
        data: { source_id: 1, target: { Player: 0 }, amount: 3, is_combat: true },
      },
      duration: 500,
    },
    lifeEffect,
  ];
  const impactDelay = lifeChangeImpactDelayMs(lifeEffect, effects, 0);
  expect(impactDelay).toBeGreaterThan(0);
  act(() => useAnimationStore.setState({
    pace: 1,
    activeStep: { effects, duration: 500, snapshotSeq: 1 },
  }));
  return impactDelay;
}

function lifeTotal() {
  const total = screen.queryByText("20");
  expect(total).not.toBeNull();
  return total!;
}

describe("LifeTotal effects pacing", () => {
  it.each([
    { name: "normal", speed: 1, effects: 1, reduced: false, duration: 0.2, colorMs: 400 },
    { name: "slow effects", speed: 1, effects: 2, reduced: false, duration: 0.4, colorMs: 800 },
    { name: "fast effects", speed: 1, effects: 0.5, reduced: false, duration: 0.1, colorMs: 200 },
    { name: "combined global and effects speed", speed: 2, effects: 1.5, reduced: false, duration: 0.6, colorMs: 1200 },
    { name: "instant effects", speed: 1, effects: 0, reduced: false, duration: 0, colorMs: 0 },
    { name: "instant global speed", speed: 0, effects: 2, reduced: false, duration: 0, colorMs: 0 },
    // Reduced motion drops the pop; the colour change is not motion and keeps its pace.
    { name: "reduced motion", speed: 2, effects: 2, reduced: true, duration: 0, colorMs: 1600 },
  ])("uses $name for the number pop and color transition", ({ speed, effects, reduced, duration, colorMs }) => {
    usePreferencesStore.setState({
      animationSpeedMultiplier: speed,
      pacingMultipliers: { ...preferences.pacingMultipliers, effects },
    });
    motionState.reduced = reduced;
    render(<LifeTotal playerId={0} />);

    const total = motionState.totals.at(-1);
    expect(total?.transition?.duration).toBeCloseTo(duration, 8);
    expect(lifeTotal().style.transitionDuration).toBe(`${colorMs}ms`);
    expect(total?.initial).toEqual(duration === 0 ? false : { scale: 1.3 });
  });

  it("uses the Director's applied pace rather than applying global speed twice", () => {
    usePreferencesStore.setState({
      animationSpeedMultiplier: 2,
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    });
    useAnimationStore.setState({ pace: 0.5 });
    render(<LifeTotal playerId={0} />);

    expect(motionState.totals.at(-1)?.transition?.duration).toBeCloseTo(0.2, 8);
    expect(lifeTotal().style.transitionDuration).toBe("400ms");
  });

  it("keeps a slow life-change flash for its scaled duration", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 } });
    render(<LifeTotal playerId={0} />);
    lifeChange();
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);

    act(() => vi.advanceTimersByTime(401));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
    act(() => vi.advanceTimersByTime(399));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it.each(["instant effects", "instant global speed"])("does not flash with %s", (setting) => {
    usePreferencesStore.setState({
      animationSpeedMultiplier: setting === "instant global speed" ? 0 : 1,
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: setting === "instant effects" ? 0 : 1 },
    });
    render(<LifeTotal playerId={0} />);
    lifeChange();

    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
  });

  it("keeps a running flash on its schedule when the effects slider moves", () => {
    render(<LifeTotal playerId={0} />);
    lifeChange();
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);

    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    act(() => vi.advanceTimersByTime(401));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it("starts a delayed damage flash at the original impact after Effects rises from zero and keeps it for 800 ms", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 } });
    render(<LifeTotal playerId={0} />);
    const impactDelay = delayedDamage();

    act(() => vi.advanceTimersByTime(impactDelay / 2));
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    act(() => vi.advanceTimersByTime(impactDelay / 2 - 1));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    act(() => vi.advanceTimersByTime(1));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);

    act(() => vi.advanceTimersByTime(799));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
    act(() => vi.advanceTimersByTime(1));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it("does not flash for delayed damage when Effects is zero at impact, even if enabled immediately afterwards", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 } });
    render(<LifeTotal playerId={0} />);
    const impactDelay = delayedDamage();

    act(() => vi.advanceTimersByTime(impactDelay - 1));
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 },
    }));
    act(() => vi.advanceTimersByTime(1));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    act(() => vi.advanceTimersByTime(800));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it("leaves no flash timer behind after unmount", () => {
    const { unmount } = render(<LifeTotal playerId={0} />);
    const before = vi.getTimerCount();
    lifeChange();
    expect(vi.getTimerCount()).toBe(before + 1);
    unmount();
    expect(vi.getTimerCount()).toBe(before);
  });

  it("still flashes the life change under reduced motion", () => {
    motionState.reduced = true;
    render(<LifeTotal playerId={0} />);
    lifeChange();

    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
  });
});
