import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type GameEvent } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { PHASING_SWEEP_MS, preparePhasingCues, preparedPhasingTilt, usePhasingCues } from "../phasingCues.ts";
import { cancelPresentationTails } from "../presentationTail.ts";
import { TURN_BANNER_FADE_MS } from "../types.ts";

const OUT: GameEvent = { type: "PermanentPhasedOut", data: { object_id: 7, indirect: false } };
const IN: GameEvent = { type: "PermanentPhasedIn", data: { object_id: 7 } };
const card = gameObjectFactory.land().onBattlefield().withId(7).params({ incarnation: 1 });

function board(out: boolean, incarnation = 1) {
  return {
    state: gameStateFactory.withObjects(card.params({
      incarnation, tapped: out,
      phase_status: out ? { status: "PhasedOut", cause: "Directly" } : { status: "PhasedIn" },
    }).build()).build(),
    seq: nextSnapshotSeq(),
    legalResult: buildLegalActionsResult(),
  };
}

let previousSpeed: number;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  previousSpeed = usePreferencesStore.getState().animationSpeedMultiplier;
  usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
  useGameStore.getState().reset();
});

afterEach(() => {
  cancelPresentationTails();
  useUiStore.getState().resetTurnBanner();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: previousSpeed });
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("live phasing cues", () => {
  it("prepares only the tilt for the accepted revision, then holds and sweeps on the banner's clock", () => {
    const before = board(true);
    useGameStore.getState().commitEngineSnapshot(before);
    useUiStore.setState({ showTurnBanner: true });
    const after = board(false);
    const settle = preparePhasingCues(after, [IN]);
    const generation = useGameStore.getState().gameSessionGeneration;
    expect(preparedPhasingTilt(before.seq, generation, 7)).toBe(false);
    expect(preparedPhasingTilt(after.seq, generation, 7)).toBe(true);
    expect(usePhasingCues.getState().get(7)).toBeUndefined();
    useGameStore.getState().commitEngineSnapshot(after);
    settle?.(true);
    vi.advanceTimersByTime(2_000);
    expect(usePhasingCues.getState().get(7)).toMatchObject({ holdTilt: true, startedAt: null });

    useUiStore.setState({ showTurnBanner: false });
    vi.advanceTimersByTime(TURN_BANNER_FADE_MS - 1);
    expect(usePhasingCues.getState().get(7)?.startedAt).toBeNull();
    vi.advanceTimersByTime(1);
    expect(usePhasingCues.getState().get(7)).toMatchObject({ startedAt: expect.any(Number), durationMs: 1100 });
    vi.advanceTimersByTime(PHASING_SWEEP_MS * 2 - 1);
    expect(usePhasingCues.getState().has(7)).toBe(true);
    vi.advanceTimersByTime(1);
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });

  it("does not replay across an unpresented phase change, even if the same occurrence phases out again", () => {
    useGameStore.getState().commitEngineSnapshot(board(false));
    const after = board(true);
    const settle = preparePhasingCues(after, [OUT, OUT]);
    useGameStore.getState().commitEngineSnapshot(after);
    settle?.(true);
    expect(usePhasingCues.getState().get(7)?.direction).toBe("out");
    useGameStore.getState().commitEngineSnapshot(board(false));
    useGameStore.getState().commitEngineSnapshot(board(true));
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });

  it("rejects a different occurrence and abandons a preparation whose board never published", () => {
    useGameStore.getState().commitEngineSnapshot(board(true));
    expect(preparePhasingCues(board(false, 2), [IN])).toBeUndefined();
    const after = board(false);
    const settle = preparePhasingCues(after, [IN]);
    settle?.(false);
    expect(preparedPhasingTilt(after.seq, useGameStore.getState().gameSessionGeneration, 7)).toBe(false);
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });

  it.each(["hidden", "reduced motion", "speed zero"])("does not prepare a visual effect at %s", (mode) => {
    useGameStore.getState().commitEngineSnapshot(board(false));
    if (mode === "hidden") vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    if (mode === "reduced motion") vi.stubGlobal("matchMedia", () => ({ matches: true }));
    if (mode === "speed zero") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    expect(preparePhasingCues(board(true), [OUT])).toBeUndefined();
  });
});
