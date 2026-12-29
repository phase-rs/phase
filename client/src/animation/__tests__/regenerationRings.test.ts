import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { cancelPresentationTails } from "../presentationTail.ts";
import {
  getRegenerationRingsSnapshot,
  REGENERATION_RING_MS,
  resetRegenerationRings,
  startRegenerationRings,
} from "../regenerationRings.ts";

const BOA = 100;
const boa = { objectId: BOA, incarnation: 0 };

function reset(): void {
  cancelPresentationTails();
  resetRegenerationRings();
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

afterEach(() => {
  reset();
  vi.clearAllTimers();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("regeneration ring cues", () => {
  it("starts at once and lives 850 ms", () => {
    startRegenerationRings([boa], 1);
    expect(getRegenerationRingsSnapshot()).toEqual([
      expect.objectContaining({ ...boa, durationMs: REGENERATION_RING_MS }),
    ]);

    vi.advanceTimersByTime(REGENERATION_RING_MS - 1);
    expect(getRegenerationRingsSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });

  it("scales the ring's life by animation speed", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    startRegenerationRings([boa], 1);

    vi.advanceTimersByTime(REGENERATION_RING_MS * 2 - 1);
    expect(getRegenerationRingsSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });

  it("starts nothing at speed 0 or while the document is hidden", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    startRegenerationRings([boa], 1);
    expect(getRegenerationRingsSnapshot()).toEqual([]);

    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    startRegenerationRings([boa], 2);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });

  it("cancels live cues when their presentation tail is discarded", () => {
    startRegenerationRings([boa, { objectId: BOA + 1, incarnation: 2 }], 1);
    expect(getRegenerationRingsSnapshot().map((cue) => cue.objectId)).toEqual([BOA, BOA + 1]);

    cancelPresentationTails();
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    vi.advanceTimersByTime(REGENERATION_RING_MS);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });
});
