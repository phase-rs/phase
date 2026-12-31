import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useHandFlightVeil } from "../../../hooks/useFlightVeil.ts";
import { flightVeilAt, flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { holdFlightVeil } from "../flightVeilHold.ts";

const OBJECT = 7;

beforeEach(() => {
  useAnimationStore.getState().clearQueue();
});

afterEach(() => {
  useAnimationStore.getState().clearQueue();
});

describe("holdFlightVeil with a cancelled-cast-return scope", () => {
  it("adds the typed scope and deletes it on release like any other scope", () => {
    const complete = vi.fn();
    const release = holdFlightVeil(OBJECT, { kind: "cancelled-cast-return", complete });
    try {
      expect(flightVeilAt(useAnimationStore.getState(), OBJECT, "Hand"))
        .toEqual({ kind: "cancelled-cast-return", complete });
      // It still conceals every surface the flight left, not only the hand.
      expect(flightVeilAt(useAnimationStore.getState(), OBJECT, "Stack")).toBe(true);
      expect(flightVeilAt(useAnimationStore.getState(), OBJECT)).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), OBJECT, "Hand")).toBe(true);
    } finally {
      release();
    }
    expect(useAnimationStore.getState().flightVeilScopes.has(OBJECT)).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(OBJECT)).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), OBJECT, "Hand")).toBe(false);

    // Releasing again does not throw, and a later hold registers cleanly.
    release();
    const nextComplete = vi.fn();
    const releaseNext = holdFlightVeil(OBJECT, { kind: "cancelled-cast-return", complete: nextComplete });
    try {
      expect(flightVeilCovers(useAnimationStore.getState(), OBJECT, "Hand")).toBe(true);
    } finally {
      releaseNext();
    }
    expect(useAnimationStore.getState().flightVeilScopes.has(OBJECT)).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(OBJECT)).toBe(false);
  });

  it("keeps full concealment while a regular hold shares the card and drops only its own scope", () => {
    const complete = vi.fn();
    const releaseReturn = holdFlightVeil(OBJECT, { kind: "cancelled-cast-return", complete });
    const releaseAll = holdFlightVeil(OBJECT);
    try {
      // A regular hold requires full concealment: no completion is exposed.
      expect(flightVeilAt(useAnimationStore.getState(), OBJECT, "Hand")).toBe(true);
      releaseReturn();
      expect(flightVeilAt(useAnimationStore.getState(), OBJECT, "Hand")).toBe(true);
      expect(useAnimationStore.getState().flightVeilScopes.get(OBJECT)?.size).toBe(1);
      expect(useAnimationStore.getState().flightVeilScopes.get(OBJECT)?.has("all")).toBe(true);
    } finally {
      releaseReturn();
      releaseAll();
    }
    expect(flightVeilCovers(useAnimationStore.getState(), OBJECT, "Hand")).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(OBJECT)).toBe(false);
  });
});

describe("useHandFlightVeil", () => {
  it("exposes the cancelled return's completion as the only hand interruption", () => {
    const complete = vi.fn();
    let release!: () => void;
    act(() => { release = holdFlightVeil(OBJECT, { kind: "cancelled-cast-return", complete }); });
    try {
      const { result } = renderHook(() => useHandFlightVeil(OBJECT));
      expect(result.current).toEqual({ hidden: true, invisible: false, interrupt: complete });
    } finally {
      act(release);
    }
  });

  it("keeps draw and regular flight veils hidden without an interruption", () => {
    let releaseFlight!: () => void;
    let releaseDraw!: () => void;
    act(() => {
      releaseFlight = holdFlightVeil(OBJECT);
      releaseDraw = useAnimationStore.getState().holdDrawVeil(OBJECT);
    });
    try {
      const { result } = renderHook(() => useHandFlightVeil(OBJECT));
      expect(result.current).toEqual({ hidden: true, invisible: true, interrupt: undefined });
      act(() => {
        releaseFlight();
        releaseDraw();
      });
      expect(result.current).toEqual({ hidden: false, invisible: false, interrupt: undefined });
    } finally {
      act(() => {
        releaseFlight();
        releaseDraw();
      });
    }
  });
});
