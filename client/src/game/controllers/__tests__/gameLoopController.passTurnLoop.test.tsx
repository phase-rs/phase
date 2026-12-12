import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, InteractionSubmission, PriorityPassingMode, ViewerInteraction } from "../../../adapter/types";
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
import { passTurnEnvelopes, passWindowEnvelopes } from "../../../test/factories/passTurnEnvelopes";
import { holdAutomaticPass, isAutomaticPassHeld } from "../../automaticPassHold";
import { dispatchPassTurn } from "../../passTurnRequest";
import { createGameLoopController } from "../gameLoopController";

const dispatchAction = vi.fn();
const dispatchPassTurnInteraction = vi.fn();
vi.mock("../../dispatch", () => ({
  dispatchAction: (...args: unknown[]) => dispatchAction(...args),
  dispatchPassTurnInteraction: (...args: unknown[]) => dispatchPassTurnInteraction(...args),
  dispatchResolveAll: vi.fn(),
}));
// The real hold, observed: each read the automatic-pass timer makes is recorded.
vi.mock("../../automaticPassHold", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../automaticPassHold")>();
  return { ...actual, isAutomaticPassHeld: vi.fn(actual.isAutomaticPassHeld) };
});

// The last block feeds the engine's own projection of the window its
// CR 732.2b loop guard hands back (Worldgorger Dragon and Animate Dead) into the
// automatic submission path. The rows before it check consumption of the
// published decision in general, with the decision chosen by the fixture.
const LOCAL = 0;
const OPPONENT = 1;
const PASS_TURN = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn", first_pass: "UnlessResponse" } as const;
const initialMode = usePreferencesStore.getState().priorityPassingMode;

/** The engine priority modes published with each window. */
let engineModes: GameState["priority_passing_modes"] = {};

/** A saved base mode, or a live engine Auto-pass over a saved Full Control,
 *  which must not stop the client's pass. */
function holdMode(mode: PriorityPassingMode) {
  usePreferencesStore.setState({ priorityPassingMode: mode === "AutoPass" ? "FullControl" : mode });
  engineModes = mode === "AutoPass" ? { [LOCAL]: mode } : {};
}

/** A window with the local seat holding priority and an opposing seat's trigger on
 *  top; the published decision is whatever `recommended` the test injects (not an
 *  engine-emitted post-loop-break envelope). */
function publishWindow(
  recommended: boolean,
  seq: number,
  auto_pass: GameState["auto_pass"],
  pass_turn_submission?: InteractionSubmission,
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
    priority_passing_modes: engineModes,
    derived: { pass_destination: { type: "Step", data: "BeginCombat" }, pass_turn_submission },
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
  dispatchPassTurnInteraction.mockReset();
  vi.mocked(isAutomaticPassHeld).mockClear();
  useMultiplayerStore.setState({ activePlayerId: LOCAL, isSpectator: false, actionPending: false });
});

afterEach(() => {
  vi.useRealTimers();
  usePreferencesStore.setState({ priorityPassingMode: initialMode });
  engineModes = {};
  useGameStore.setState({ viewerInteraction: null, autoPassRecommended: false });
});

describe("the client beat follows the published recommendation (generic consumption, not the loop break)", () => {
  const cases: Array<[string, PriorityPassingMode, GameState["auto_pass"]]> = [
    ["an opposing turn-boundary request (own request armed)", "SkipLowUseWindows", { [LOCAL]: PASS_TURN }],
    ["opposing standing Auto-pass (own seat on Auto-pass)", "AutoPass", {}],
  ];

  it.each(cases)("sends no further pass while the engine publishes the window as not passable: %s", async (_label, mode, auto_pass) => {
    holdMode(mode);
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
    holdMode(mode);
    publishWindow(true, 1, auto_pass);
    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    await vi.advanceTimersByTimeAsync(1_000);
    publishWindow(true, 2, auto_pass);
    await vi.advanceTimersByTimeAsync(1_000);

    expect(passesSent()).toBeGreaterThanOrEqual(2);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" }, LOCAL, {
      automated: true, onCardGestureDrop: expect.any(Function),
    });
    controller.dispose();
  });
});

describe("the client beat while a Pass turn press is on its way", () => {
  it("sends nothing while held, then passes without any new board", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    publishWindow(true, 1, {});
    const release = holdAutomaticPass();
    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    // Far more beats than the three attempts an offer gets.
    await vi.advanceTimersByTimeAsync(10_000);
    expect(passesSent()).toBe(0);

    release();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(passesSent()).toBeGreaterThanOrEqual(1);
    controller.dispose();
  });

  it("the actual press: the timer fires during its delayed bound submission, sends nothing, then passes after it settles", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    const press = {
      interactionId: "pass-turn.0.1" as InteractionSubmission["interactionId"],
      response: { type: "choose", data: { choiceId: "pass-turn.0.1.pass-turn" } },
    } as InteractionSubmission;
    publishWindow(true, 1, {}, press);
    let settle!: () => void;
    dispatchPassTurnInteraction.mockImplementation(() => new Promise<void>((resolve) => {
      settle = () => resolve();
    }));
    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    const pressed = dispatchPassTurn();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(dispatchPassTurnInteraction.mock.calls).toEqual([[press, LOCAL]]);
    expect(
      vi.mocked(isAutomaticPassHeld).mock.results.some((result) => result.value === true),
      "the timer fired and found the press holding the window",
    ).toBe(true);
    expect(passesSent()).toBe(0);

    settle();
    await pressed;
    // No new board: the same still-passable offer is passed.
    await vi.advanceTimersByTimeAsync(1_000);
    expect(passesSent()).toBeGreaterThanOrEqual(1);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" }, LOCAL, {
      automated: true, onCardGestureDrop: expect.any(Function),
    });
    controller.dispose();
  });
});

describe("the window the engine hands back from a Pass turn loop", () => {
  const env = passWindowEnvelopes.loopHandedBack;

  function publishEnvelope(view: ViewerInteraction, seq: number) {
    const state = buildGameState({
      players: buildPlayers([0, 1]),
      seat_order: [0, 1],
      active_player: 0,
      priority_player: env.viewer,
      phase: "PreCombatMain",
      objects: { 1: buildGameObject({ id: 1, name: "Animate Dead", controller: 0 }) },
      stack: [buildStackEntry({ id: 1, source_id: 1, controller: 0 })],
      waiting_for: env.waitingFor,
      auto_pass: env.autoPass ?? {},
      derived: { pass_destination: env.passDestination },
    });
    useMultiplayerStore.setState({ activePlayerId: env.viewer });
    useGameStore.setState({
      gameMode: "online",
      gameState: state,
      waitingFor: env.waitingFor,
      legalActions: [],
      viewerInteraction: view,
      autoPassRecommended: view.autoPassRecommended,
      lastCommittedSeq: seq,
    });
  }

  beforeEach(() => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
  });

  it("is not passed automatically, so the player decides", async () => {
    publishEnvelope(env.viewerInteraction, 1);
    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    await vi.advanceTimersByTimeAsync(10_000);
    publishEnvelope(env.viewerInteraction, 2);
    await vi.advanceTimersByTimeAsync(10_000);

    expect(passesSent()).toBe(0);
    controller.dispose();
  });

  it("stays the player's after Stop passing", async () => {
    publishEnvelope(passWindowEnvelopes.loopCancelled.viewerInteraction, 1);
    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    await vi.advanceTimersByTimeAsync(10_000);

    expect(passesSent()).toBe(0);
    controller.dispose();
  });

  // Reach guard: nothing but the recommendation holds this window.
  it("would be passed if the engine recommended it", async () => {
    publishEnvelope({ ...env.viewerInteraction, autoPassRecommended: true }, 1);
    const controller = createGameLoopController({ mode: "online" });
    controller.start();

    await vi.advanceTimersByTimeAsync(1_000);

    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" }, env.viewer, {
      automated: true, onCardGestureDrop: expect.any(Function),
    });
    controller.dispose();
  });
});
