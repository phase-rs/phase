import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type GameEvent, type GameObject } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { PHASING_SWEEP_MS, preparePhasingCues, turnBannerPaint, usePhasingCues } from "../phasingCues.ts";
import { cancelPresentationTails, commitPresentationTail, trackFlight } from "../presentationTail.ts";
import type { PacingCategory } from "../types.ts";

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
let faces: HTMLElement;
beforeEach(() => {
  faces = document.createElement("div");
  faces.innerHTML = `<div data-permanent-card="7" data-object-incarnation="1"></div>
    <div data-permanent-card="8" data-object-incarnation="1"></div>`;
  document.body.append(faces);
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  previousPacing = { animationSpeedMultiplier, pacingMultipliers };
  usePreferencesStore.setState({ animationSpeedMultiplier: 2, pacingMultipliers: { ...pacingMultipliers, effects: 1 } });
  useGameStore.getState().reset();
});

afterEach(() => {
  faces.remove();
  cancelPresentationTails();
  turnBannerPaint.setState(false, true);
  useUiStore.getState().resetTurnBanner();
  useGameStore.getState().reset();
  usePreferencesStore.setState(previousPacing);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("live phasing cues", () => {
  it("starts both sweeps together only when the rendered banner exits", () => {
    const other = card.withId(8).build();
    const before = board(true, 1, other);
    useGameStore.getState().commitEngineSnapshot(before);
    useUiStore.setState({ showTurnBanner: true });
    turnBannerPaint.setState(true, true);
    const after = board(false, 1, { ...other, phase_status: { status: "PhasedOut", cause: "Directly" } });
    const settle = preparePhasingCues(after, [IN, { type: "PermanentPhasedOut", data: { object_id: 8, indirect: false } }]);
    expect(usePhasingCues.getState().get(7)).toBeUndefined();
    useGameStore.getState().commitEngineSnapshot(after);
    settle?.();
    expect(usePhasingCues.getState().get(8)).toMatchObject({ direction: "out", startedAt: null });
    vi.advanceTimersByTime(2_000);
    expect(usePhasingCues.getState().get(7)).toMatchObject({ direction: "in", startedAt: null });

    useUiStore.setState({ showTurnBanner: false });
    vi.advanceTimersByTime(2_000);
    expect(useGameStore.getState().gameState).toBe(after.state);
    expect(usePhasingCues.getState().get(7)?.startedAt).toBeNull();
    expect(usePhasingCues.getState().get(8)?.startedAt).toBeNull();
    turnBannerPaint.setState(false, true);
    const startedAt = performance.now();
    expect(usePhasingCues.getState().get(7)).toMatchObject({ startedAt, durationMs: 1100 });
    expect(usePhasingCues.getState().get(8)).toMatchObject({ startedAt, durationMs: 1100 });
    vi.advanceTimersByTime(PHASING_SWEEP_MS * 2 - 1);
    expect(usePhasingCues.getState().size).toBe(2);
    vi.advanceTimersByTime(1);
    expect(usePhasingCues.getState().size).toBe(0);
  });

  it("starts the queued sweep after a replacement banner even if the publication watchdog fires", () => {
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    usePreferencesStore.getState().setPacingMultiplier("banners", 2);
    useGameStore.getState().commitEngineSnapshot(board(true));
    useUiStore.getState().flashTurnBanner("Your Turn", 3, true);
    turnBannerPaint.setState(true, true);
    const after = board(false);
    const settle = preparePhasingCues(after, [IN]);
    const cancelFlight = vi.fn();
    trackFlight(after.seq, cancelFlight);
    useGameStore.getState().commitEngineSnapshot(after);
    settle?.();
    commitPresentationTail(after.seq);

    vi.advanceTimersByTime(3_000);
    useUiStore.getState().flashTurnBanner("Opponent's Turn", 4, false);
    vi.advanceTimersByTime(5_000);
    expect(cancelFlight).toHaveBeenCalledOnce();
    expect(usePhasingCues.getState().get(7)).toMatchObject({ startedAt: null });
    vi.advanceTimersByTime(1_000);
    expect(useUiStore.getState().showTurnBanner).toBe(false);
    expect(usePhasingCues.getState().get(7)?.startedAt).toBeNull();
    turnBannerPaint.setState(false, true);
    expect(usePhasingCues.getState().get(7)?.startedAt).toBe(performance.now());
  });

  it("retires both a running and a queued sweep when Effects is turned off", () => {
    const other = card.withId(8).build();
    useGameStore.getState().commitEngineSnapshot(board(true, 1, other));
    // A banner request with no paint owner must not stall the line.
    useUiStore.setState({ showTurnBanner: true });
    const after = board(false, 1, other);
    const startFirst = preparePhasingCues(after, [IN]);
    useGameStore.getState().commitEngineSnapshot(after);
    startFirst?.();
    expect(usePhasingCues.getState().get(7)?.startedAt).toBe(performance.now());

    turnBannerPaint.setState(true, true);
    const next = board(false, 1, { ...other, phase_status: { status: "PhasedOut", cause: "Directly" } });
    const startSecond = preparePhasingCues(next, [{ type: "PermanentPhasedOut", data: { object_id: 8, indirect: false } }]);
    useGameStore.getState().commitEngineSnapshot(next);
    startSecond?.();
    expect(usePhasingCues.getState().get(8)?.startedAt).toBeNull();

    usePreferencesStore.getState().setPacingMultiplier("effects", 0);
    expect(usePhasingCues.getState().size).toBe(0);
    useUiStore.setState({ showTurnBanner: false });
    turnBannerPaint.setState(false, true);
    usePreferencesStore.getState().setPacingMultiplier("effects", 1);
    expect(usePhasingCues.getState().size).toBe(0);
  });

  it("does not replay across an unpresented phase change, even if the same occurrence phases out again", () => {
    useGameStore.getState().commitEngineSnapshot(board(false));
    const after = board(true);
    const settle = preparePhasingCues(after, [OUT, OUT]);
    useGameStore.getState().commitEngineSnapshot(after);
    settle?.();
    expect(usePhasingCues.getState().get(7)?.direction).toBe("out");
    useGameStore.getState().commitEngineSnapshot(board(false));
    useGameStore.getState().commitEngineSnapshot(board(true));
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });

  it.each(["data-seat-held", "class", "data-swing-original"])("does not sweep a face revealed after publication under %s", (veil) => {
    useGameStore.getState().commitEngineSnapshot(board(false));
    faces.setAttribute(veil, veil === "class" ? "invisible" : "");
    const after = board(true);
    const settle = preparePhasingCues(after, [OUT]);
    useGameStore.getState().commitEngineSnapshot(after);
    settle?.();
    faces.removeAttribute(veil);
    expect(useGameStore.getState().gameState).toBe(after.state);
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });

  it("rejects a different occurrence and abandons a preparation whose board never published", () => {
    useGameStore.getState().commitEngineSnapshot(board(true));
    expect(preparePhasingCues(board(false, 2), [IN])).toBeUndefined();
    const after = board(false);
    const settle = preparePhasingCues(after, [IN]);
    expect(settle).toBeDefined();
    settle?.();
    expect(usePhasingCues.getState().has(7)).toBe(false);
  });

  it("does not decorate at effects pacing zero", () => {
    useGameStore.getState().commitEngineSnapshot(board(true));
    useUiStore.setState({ showTurnBanner: true });
    usePreferencesStore.getState().setPacingMultiplier("effects", 0);
    const after = board(false);
    expect(preparePhasingCues(after, [IN])).toBeUndefined();
  });

  it.each(["hidden", "reduced motion", "speed zero"])("does not prepare a visual effect at %s", (mode) => {
    useGameStore.getState().commitEngineSnapshot(board(false));
    if (mode === "hidden") vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    if (mode === "reduced motion") vi.stubGlobal("matchMedia", () => ({ matches: true }));
    if (mode === "speed zero") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    expect(preparePhasingCues(board(true), [OUT])).toBeUndefined();
  });
});
