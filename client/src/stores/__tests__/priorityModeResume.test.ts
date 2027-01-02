import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameState, PriorityPassingMode } from "../../adapter/types";
import { resumeLocalGameInline } from "../../adapter/types";
import { resumeWithGameplayPreferences } from "../gameStore";
import { usePreferencesStore } from "../preferencesStore";

/** A restored game whose seat 0 holds `mode` and no phase stops. */
function restored(mode: PriorityPassingMode) {
  return {
    state: { priority_passing_modes: { 0: mode }, phase_stops: {} } as unknown as GameState,
    legalResult: { actions: [], autoPassRecommended: false },
    localPosition: {
      installation: "installation",
      position: "position",
      scope: null,
      resumable: false,
      gameNumber: 1,
      turnNumber: 1,
      undoWindow: 0,
    },
  };
}

const initialMode = usePreferencesStore.getState().priorityPassingMode;

beforeEach(() => {
  usePreferencesStore.setState({ priorityPassingMode: "FullControl", phaseStops: [] });
});

afterEach(() => {
  usePreferencesStore.setState({ priorityPassingMode: initialMode });
});

describe("resuming a saved game with the saved base mode", () => {
  it.each<[PriorityPassingMode, unknown[]]>([
    ["AutoPass", []],
    ["Standard", [[{ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }, 0]]],
  ])("resumeWithGameplayPreferences over an installed %s", async (installed, sends) => {
    const submitAction = vi.fn(async () => ({ events: [] }));
    const resumeRestoredGameState = vi.fn(async () => null);
    const adapter = {
      getSnapshot: vi.fn(async () => ({ ...restored(installed), seq: 1 })),
      submitAction,
      resumeRestoredGameState,
    } as unknown as EngineAdapter;

    await resumeWithGameplayPreferences(adapter);

    expect(submitAction.mock.calls).toEqual(sends);
    expect(resumeRestoredGameState).toHaveBeenCalledTimes(1);
  });

  const resumeInWorker = (installed: PriorityPassingMode, action: () => unknown) =>
    resumeLocalGameInline(
      () => {},
      () => ({}) as ReturnType<Parameters<typeof resumeLocalGameInline>[1]>,
      () => restored(installed),
      () => [],
      () => {
        throw new Error("an unresumable position is not captured");
      },
      () => {},
      undefined,
      {
        viewerId: 0,
        preferences: { priorityPassingMode: "FullControl", phaseStops: [] },
        action,
      },
    );

  it("installLocalResumePreferences leaves an installed Auto-pass alone", () => {
    const action = vi.fn();

    resumeInWorker("AutoPass", action);

    expect(action).not.toHaveBeenCalled();
  });

  it("installLocalResumePreferences installs the base mode over another one", () => {
    const action = vi.fn(() => "refused");

    expect(() => resumeInWorker("Standard", action)).toThrow("refused");
    expect(action).toHaveBeenCalledWith(0, {
      type: "SetPriorityPassingMode",
      data: { mode: "FullControl" },
    });
  });
});
