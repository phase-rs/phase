import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { defaultPacingMultipliers } from "../../adapter/types.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { cancelPresentationTails } from "../presentationTail.ts";
import {
  getRegenerationRingsSnapshot,
  REGENERATION_RING_MS,
  REGENERATION_TURN_MS,
  resetRegenerationRings,
  startRegenerationRings,
} from "../regenerationRings.ts";

const BOA = 100;

function reset(): void {
  cancelPresentationTails();
  resetRegenerationRings();
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, pacingMultipliers: defaultPacingMultipliers() });
});

afterEach(() => {
  reset();
  vi.clearAllTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("regeneration ring cues", () => {
  it("waits for an untapped card's 220 ms turn, then lives 850 ms", () => {
    startRegenerationRings([{ objectId: BOA, tappedBefore: false }], 1);

    vi.advanceTimersByTime(REGENERATION_TURN_MS - 1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);

    vi.advanceTimersByTime(1);
    expect(getRegenerationRingsSnapshot()).toEqual([
      expect.objectContaining({ objectId: BOA, durationMs: REGENERATION_RING_MS }),
    ]);

    vi.advanceTimersByTime(REGENERATION_RING_MS - 1);
    expect(getRegenerationRingsSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });

  it("starts at once for an already-tapped card and scales both durations by speed", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    startRegenerationRings([{ objectId: BOA, tappedBefore: true }], 1);

    expect(getRegenerationRingsSnapshot()).toEqual([
      expect.objectContaining({ objectId: BOA, durationMs: REGENERATION_RING_MS * 2 }),
    ]);
    vi.advanceTimersByTime(REGENERATION_RING_MS * 2 - 1);
    expect(getRegenerationRingsSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });

  it("waits 440 ms for an untapped card's turn at speed 2", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    startRegenerationRings([{ objectId: BOA, tappedBefore: false }], 1);

    vi.advanceTimersByTime(REGENERATION_TURN_MS * 2 - 1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(getRegenerationRingsSnapshot()).toHaveLength(1);
  });

  it("times an untapped card's turn by effects pacing, not the ring's life", () => {
    usePreferencesStore.setState({
      pacingMultipliers: { ...defaultPacingMultipliers(), effects: 2 },
    });
    startRegenerationRings([{ objectId: BOA, tappedBefore: false }], 1);

    vi.advanceTimersByTime(REGENERATION_TURN_MS * 2 - 1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(getRegenerationRingsSnapshot()).toEqual([
      expect.objectContaining({ objectId: BOA, durationMs: REGENERATION_RING_MS }),
    ]);
  });

  it("starts at once under reduced motion, when the card does not turn", () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(prefers-reduced-motion: reduce)",
    }));
    startRegenerationRings([{ objectId: BOA, tappedBefore: false }], 1);

    expect(getRegenerationRingsSnapshot()).toEqual([
      expect.objectContaining({ objectId: BOA, durationMs: REGENERATION_RING_MS }),
    ]);
    vi.advanceTimersByTime(REGENERATION_RING_MS - 1);
    expect(getRegenerationRingsSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });

  it("starts nothing at speed 0 or while the document is hidden", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    startRegenerationRings([{ objectId: BOA, tappedBefore: true }], 1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);

    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    startRegenerationRings([{ objectId: BOA, tappedBefore: true }], 2);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });

  it("cancels a waiting cue and a live cue when its presentation tail is discarded", () => {
    startRegenerationRings([
      { objectId: BOA, tappedBefore: false },
      { objectId: BOA + 1, tappedBefore: true },
    ], 1);
    expect(getRegenerationRingsSnapshot().map((cue) => cue.objectId)).toEqual([BOA + 1]);

    cancelPresentationTails();
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    vi.advanceTimersByTime(REGENERATION_RING_MS + REGENERATION_TURN_MS);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });
});
