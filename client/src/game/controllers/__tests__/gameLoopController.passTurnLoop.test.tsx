import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, PriorityPassingMode, ViewerInteraction } from "../../../adapter/types";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { buildGameObject } from "../../../test/factories/gameObjectFactory";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
  recommendedPassView,
} from "../../../test/factories/gameStateFactory";
import { passTurnEnvelopes } from "../../../test/factories/passTurnEnvelopes";
import { createGameLoopController } from "../gameLoopController";

const dispatchAction = vi.fn();
vi.mock("../../dispatch", () => ({
  dispatchAction: (...args: unknown[]) => dispatchAction(...args),
  dispatchResolveAll: vi.fn(),
}));

// SCOPE: these are recommendation-consumption tests, NOT a proof of the loop
// break. The controller sends an automatic pass exactly when the engine
// publishes the window as passable (`autoPassRecommended`), and sends none when
// it does not. The `false` here is injected by the fixture. The engine does not
// publish `false` after its CR 732.2a/b break: its post-break recommendation
// equals the base ladder's (asserted against the real Worldgorger Dragon +
// Animate Dead runner in `engine_auto_pass_decision_tests.rs`). The loop break
// itself is therefore proved on the engine side only.
const LOCAL = 0;
const OPPONENT = 1;
const PASS_TURN = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn", first_pass: "UnlessResponse" } as const;
const initialMode = usePreferencesStore.getState().priorityPassingMode;

/** A window with the local seat holding priority and an opposing seat's trigger on
 *  top; the published decision is whatever `recommended` the test injects (not an
 *  engine-emitted post-loop-break envelope). */
function publishWindow(
  recommended: boolean,
  seq: number,
  auto_pass: GameState["auto_pass"],
) {
  const state = buildGameState({
    players: buildPlayers([0, 1, 2]),
    seat_order: [0, 1, 2],
    turn_number: 4,
    active_player: OPPONENT,
    priority_player: LOCAL,
    phase: "PreCombatMain",
    objects: { 1: buildGameObject({ id: 1, name: "Worldgorger Dragon", controller: OPPONENT }) },
    stack: [buildStackEntry({ id: 1, source_id: 1, controller: OPPONENT })],
    waiting_for: buildPriorityWaitingFor({ data: { player: LOCAL } }),
    auto_pass,
    derived: { pass_destination: { type: "Step", data: "BeginCombat" } },
  });
  // Not passable: the engine's real envelope for a live request stopped at an
  // opposing object. Passable: a hand-built control (the engine publishes it
  // for a window it would pass).
  const view: ViewerInteraction = recommended
    ? recommendedPassView("t", LOCAL)
    : passTurnEnvelopes.plainOwnRequest.viewerInteraction;
  useGameStore.setState({
    gameMode: "online",
    gameState: state,
    waitingFor: state.waiting_for,
    legalActions: [],
    viewerInteraction: view,
    autoPassRecommended: recommended,
    lastCommittedSeq: seq,
  });
}

function passesSent() {
  return dispatchAction.mock.calls.filter(
    ([action]) => (action as { type: string }).type === "PassPriority",
  ).length;
}

beforeEach(() => {
  vi.useFakeTimers();
  dispatchAction.mockReset();
  dispatchAction.mockResolvedValue(undefined);
  useMultiplayerStore.setState({ activePlayerId: LOCAL, isSpectator: false, actionPending: false });
});

afterEach(() => {
  vi.useRealTimers();
  usePreferencesStore.setState({ priorityPassingMode: initialMode });
  useGameStore.setState({ viewerInteraction: null, autoPassRecommended: false });
});

describe("the client beat follows the published recommendation (generic consumption, not the loop break)", () => {
  const cases: Array<[string, PriorityPassingMode, GameState["auto_pass"]]> = [
    ["an opposing turn-boundary request (own request armed)", "SkipLowUseWindows", { [LOCAL]: PASS_TURN }],
    ["opposing standing Auto-pass (own seat on Auto-pass)", "AutoPass", {}],
  ];

  it.each(cases)("sends no further pass while the engine publishes the window as not passable: %s", async (_label, mode, auto_pass) => {
    usePreferencesStore.setState({ priorityPassingMode: mode });
    publishWindow(false, 1, auto_pass);
    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    await vi.advanceTimersByTimeAsync(10_000);
    // Later commits that still publish the same decision (a retry, an opposing
    // seat's action) do not restart the beat either.
    for (let seq = 2; seq <= 4; seq += 1) {
      publishWindow(false, seq, auto_pass);
      await vi.advanceTimersByTimeAsync(10_000);
    }

    expect(passesSent()).toBe(0);
    controller.dispose();
  });

  it.each(cases)("is driven only by that decision: the same window published as passable continues: %s", async (_label, mode, auto_pass) => {
    usePreferencesStore.setState({ priorityPassingMode: mode });
    publishWindow(true, 1, auto_pass);
    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    await vi.advanceTimersByTimeAsync(1_000);
    publishWindow(true, 2, auto_pass);
    await vi.advanceTimersByTimeAsync(1_000);

    expect(passesSent()).toBeGreaterThanOrEqual(2);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" }, LOCAL, { automated: true });
    controller.dispose();
  });
});
