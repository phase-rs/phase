import { afterEach, describe, expect, it, vi } from "vitest";

import type { InteractionSubmission, PriorityPassingMode } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { dispatchAction, dispatchPassTurnInteraction } from "../dispatch";
import { dispatchPassTurn } from "../passTurnRequest";

// The request every mode sent before the reaction-aware Pass turn existed.
const BASE_REQUEST = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } as const;

const OFFER = {
  interactionId: "pass-turn.0.1" as InteractionSubmission["interactionId"],
  response: { type: "choose", data: { choiceId: "pass-turn.0.1.pass-turn" } },
} as InteractionSubmission;

vi.mock("../dispatch", () => ({
  dispatchAction: vi.fn(),
  dispatchPassTurnInteraction: vi.fn(async () => undefined),
}));

const initialMode = usePreferencesStore.getState().priorityPassingMode;
const initialGameState = useGameStore.getState().gameState;

afterEach(() => {
  usePreferencesStore.setState({ priorityPassingMode: initialMode });
  useGameStore.setState({ gameState: initialGameState });
});

/**
 * Put the player on `mode` with the engine offering OFFER: a saved base mode, or
 * a live engine Auto-pass over a saved base mode that must not decide anything.
 */
function holdMode(mode: PriorityPassingMode) {
  usePreferencesStore.setState({
    priorityPassingMode: mode === "AutoPass" ? "SkipLowUseWindows" : mode,
  });
  const state = gameStateFactory.withPlayers(0, 1).priority(0).build();
  useGameStore.setState({
    gameState: {
      ...state,
      priority_passing_modes: mode === "AutoPass" ? { 0: mode } : {},
      derived: { ...state.derived, pass_turn_submission: OFFER },
    },
  });
}

/** Press Pass turn on `mode`; returns what was sent. */
async function press(mode: PriorityPassingMode) {
  holdMode(mode);
  vi.mocked(dispatchAction).mockClear();
  vi.mocked(dispatchPassTurnInteraction).mockClear();
  await dispatchPassTurn();
  return {
    actions: vi.mocked(dispatchAction).mock.calls.map((call) => call[0]),
    submissions: vi.mocked(dispatchPassTurnInteraction).mock.calls.map((call) => call[0]),
  };
}

/** The request of the one `SetAutoPass` sent. */
function sentRequest(actions: unknown[]) {
  expect(actions).toHaveLength(1);
  const [action] = actions as Array<{ type: string; data: { mode: object } }>;
  expect(action.type).toBe("SetAutoPass");
  return action.data.mode;
}

describe("the Pass turn request each mode sends", () => {
  it("Standard sends the base request, byte for byte", async () => {
    const { actions, submissions } = await press("Standard");
    const request = sentRequest(actions);
    expect(request).toEqual(BASE_REQUEST);
    expect(JSON.stringify(request)).toBe(JSON.stringify(BASE_REQUEST));
    expect("first_pass" in request).toBe(false);
    expect(submissions).toEqual([]);
  });

  it("Full Control sends the base request, byte for byte", async () => {
    const { actions, submissions } = await press("FullControl");
    const request = sentRequest(actions);
    expect(JSON.stringify(request)).toBe(JSON.stringify(BASE_REQUEST));
    expect("first_pass" in request).toBe(false);
    expect(submissions).toEqual([]);
  });

  it("Auto-pass sends the base request, byte for byte", async () => {
    const { actions, submissions } = await press("AutoPass");
    const request = sentRequest(actions);
    expect(JSON.stringify(request)).toBe(JSON.stringify(BASE_REQUEST));
    expect("first_pass" in request).toBe(false);
    expect(submissions).toEqual([]);
  });

  it("Fewer stops asks the engine to hold the first window for a response through its own submission", async () => {
    // The engine's offer is the reaction-aware request; the client sends it
    // unchanged and never builds the request itself.
    const { actions, submissions } = await press("SkipLowUseWindows");
    expect(submissions).toEqual([OFFER]);
    expect(actions).toEqual([]);
  });

  it("reads the effective mode afresh on each press, for each mode", async () => {
    const modes: PriorityPassingMode[] = ["Standard", "FullControl", "SkipLowUseWindows", "AutoPass"];
    for (const mode of modes) {
      vi.mocked(dispatchAction).mockClear();
      vi.mocked(dispatchPassTurnInteraction).mockClear();
      holdMode(mode);
      await dispatchPassTurn();
      if (mode === "SkipLowUseWindows") {
        // Fewer stops echoes the engine's own submission; no raw request.
        expect(vi.mocked(dispatchPassTurnInteraction).mock.calls.map((call) => call[0])).toEqual([OFFER]);
        expect(dispatchAction).not.toHaveBeenCalled();
      } else {
        expect(vi.mocked(dispatchAction).mock.calls.map((call) => call[0])).toEqual(
          [{ type: "SetAutoPass", data: { mode: BASE_REQUEST } }],
        );
        expect(dispatchPassTurnInteraction).not.toHaveBeenCalled();
      }
    }
  });
});
