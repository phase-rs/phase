import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type GameEvent, type GameObject } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { PHASING_SWEEP_MS, preparePhasingCues, preparedPhasingTilt, usePhasingCues } from "../phasingCues.ts";
import { cancelPresentationTails } from "../presentationTail.ts";
import { TURN_BANNER_FADE_MS, type PacingCategory } from "../types.ts";

const OUT: GameEvent = { type: "PermanentPhasedOut", data: { object_id: 7, indirect: false } };
const IN: GameEvent = { type: "PermanentPhasedIn", data: { object_id: 7 } };
const card = gameObjectFactory.land().onBattlefield().withId(7).params({ incarnation: 1 });

function board(out: boolean, incarnation = 1, ...others: GameObject[]) {
  return {
    state: gameStateFactory.withObjects(card.params({
      incarnation, tapped: out,
      phase_status: out ? { status: "PhasedOut", cause: "Directly" } : { status: "PhasedIn" },
    }).build(), ...others).build(),
    seq: nextSnapshotSeq(),
    legalResult: buildLegalActionsResult(),
  };
}

let previousPacing: { animationSpeedMultiplier: number; pacingMultipliers: Record<PacingCategory, number> };
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  previousPacing = { animationSpeedMultiplier, pacingMultipliers };
  usePreferencesStore.setState({ animationSpeedMultiplier: 2, pacingMultipliers: { ...pacingMultipliers, effects: 1 } });
  useGameStore.getState().reset();
});

afterEach(() => {
  cancelPresentationTails();
  useUiStore.getState().resetTurnBanner();
  useGameStore.getState().reset();
  usePreferencesStore.setState(previousPacing);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("live phasing cues", () => {
  it("prepares the accepted phase-in tilt and starts both sweeps together after the banner fades", () => {
    const other = card.withId(8).build();
    const before = board(true, 1, other);
    useGameStore.getState().commitEngineSnapshot(before);
    useUiStore.setState({ showTurnBanner: true });
    const after = board(false, 1, { ...other, phase_status: { status: "PhasedOut", cause: "Directly" } });
    const settle = preparePhasingCues(after, [IN, { type: "PermanentPhasedOut", data: { object_id: 8, indirect: false } }]);
    const generation = useGameStore.getState().gameSessionGeneration;
    expect(preparedPhasingTilt(before.seq, generation, 7)).toBe(false);
    expect(preparedPhasingTilt(after.seq, generation, 7)).toBe(true);
    expect(usePhasingCues.getState().get(7)).toBeUndefined();
    useGameStore.getState().commitEngineSnapshot(after);
    settle?.(true);
    expect(usePhasingCues.getState().get(8)).toMatchObject({ direction: "out", startedAt: null });
    vi.advanceTimersByTime(2_000);
    expect(usePhasingCues.getState().get(7)).toMatchObject({ holdTilt: true, startedAt: null });

    useUiStore.setState({ showTurnBanner: false });
    vi.advanceTimersByTime(TURN_BANNER_FADE_MS - 1);
    expect(usePhasingCues.getState().get(7)?.startedAt).toBeNull();
    expect(usePhasingCues.getState().get(8)?.startedAt).toBeNull();
    vi.advanceTimersByTime(1);
    const startedAt = performance.now();
    expect(usePhasingCues.getState().get(7)).toMatchObject({ startedAt, durationMs: 1100 });
    expect(usePhasingCues.getState().get(8)).toMatchObject({ startedAt, durationMs: 1100 });
    vi.advanceTimersByTime(PHASING_SWEEP_MS * 2 - 1);
    expect(usePhasingCues.getState().size).toBe(2);
    vi.advanceTimersByTime(1);
    expect(usePhasingCues.getState().size).toBe(0);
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

  it("does not prepare or publish a phase-in hold at effects pacing zero", () => {
    useGameStore.getState().commitEngineSnapshot(board(true));
    useUiStore.setState({ showTurnBanner: true });
    usePreferencesStore.getState().setPacingMultiplier("effects", 0);
    const after = board(false);
    const settle = preparePhasingCues(after, [IN]);
    expect(preparedPhasingTilt(after.seq, useGameStore.getState().gameSessionGeneration, 7)).toBe(false);
    useGameStore.getState().commitEngineSnapshot(after);
    settle?.(true);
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
