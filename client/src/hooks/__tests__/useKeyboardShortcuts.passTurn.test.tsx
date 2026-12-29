import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render } from "@testing-library/react";

import { ActionButton } from "../../components/board/ActionButton";
import { useKeyboardShortcuts } from "../useKeyboardShortcuts";
import { dispatchAction, dispatchPassTurnInteraction } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { createGameLoopController } from "../../game/controllers/gameLoopController";
import { newCardGestureHoldOwner, useUiStore } from "../../stores/uiStore";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
  recommendedPassView,
} from "../../test/factories/gameStateFactory";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory";
import { envelopeAutoPass, passTurnEnvelopes } from "../../test/factories/passTurnEnvelopes";
import type { GameState, InteractionSubmission, PriorityPassingMode, ViewerInteraction } from "../../adapter/types";

import { passWindowEnvelopes } from "../../test/factories/passTurnEnvelopes";
import { forgetPassPresses, usePassPress } from "../../game/passPressState";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

vi.mock("../../game/dispatch", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  const dispatchAction = vi.fn(async (_action: unknown) => undefined);
  const dispatchActionWithOutcome = vi.fn(async (action: unknown) => {
    await dispatchAction(action);
    return { status: "applied" } as const;
  });
  const dispatchPassTurnInteraction = vi.fn(async () => undefined);
  return { ...actual, dispatchAction, dispatchActionWithOutcome, dispatchPassTurnInteraction };
});

const BASE_MODE = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } as const;
const initialMode = usePreferencesStore.getState().priorityPassingMode;
/** The engine's Pass turn submission for the viewer's decision. */
const PASS_TURN = {
  interactionId: "pass-turn.0.1" as InteractionSubmission["interactionId"],
  response: { type: "choose", data: { choiceId: "pass-turn.0.1.pass-turn" } },
} as InteractionSubmission;

/** The actions sent, in order. */
const sent = () => vi.mocked(dispatchAction).mock.calls.map(([action]) => action);
/** The interaction submissions sent, in order. */
const submitted = () => vi.mocked(dispatchPassTurnInteraction).mock.calls.map((call) => call[0]);

function Harness() {
  useKeyboardShortcuts();
  return null;
}

function seatState(seat: number, extra: Partial<GameState> = {}): GameState {
  return buildGameState({
    players: buildPlayers([0, 1, 2]),
    seat_order: [0, 1, 2],
    active_player: seat,
    priority_player: seat,
    waiting_for: buildPriorityWaitingFor({ data: { player: seat } }),
    auto_pass: {},
    derived: { pass_turn_submission: PASS_TURN },
    ...extra,
  } as Partial<GameState>);
}

function pressEnterOnBoard() {
  const board = document.body.appendChild(document.createElement("div"));
  act(() => {
    board.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
}

function pressEscapeOnBoard() {
  const board = document.body.appendChild(document.createElement("div"));
  act(() => {
    board.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
}

function mountSeat(seat: number, state: GameState, view: ViewerInteraction | null = null) {
  act(() => {
    useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: false });
    useGameStore.setState({
      gameMode: "online",
      gameState: state,
      waitingFor: state.waiting_for,
      stateHistory: [],
      viewerInteraction: view,
    });
    useUiStore.setState({ pendingAbilityChoice: null, helpSheetOpen: false });
  });
  render(<Harness />);
}

beforeEach(() => {
  vi.mocked(dispatchAction).mockClear();
  vi.mocked(dispatchPassTurnInteraction).mockClear();
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  usePreferencesStore.setState({ priorityPassingMode: initialMode });
});

it("Space passes a window held by a card gesture until auto-pass resumes on release", () => {
  usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  const state = seatState(0, {
    phase: "PreCombatMain",
    objects: buildObjectMap(buildGameObject({ id: 1 })),
    derived: { pass_destination: { type: "Step", data: "BeginCombat" } },
  } as Partial<GameState>);
  mountSeat(0, state);
  const { autoPassRecommended } = useGameStore.getState();
  act(() => useGameStore.setState({ gameMode: "local", autoPassRecommended: true }));
  render(<ActionButton />);
  const controller = createGameLoopController({ mode: "local" });
  const owner = newCardGestureHoldOwner();

  try {
    act(() => controller.start());
    expect(usePassPress.getState().automatic).toBe(true);
    act(() => useUiStore.getState().acquireCardGestureHold(owner));
    fireEvent.keyDown(document.body, { key: " ", code: "Space" });
    expect(sent()).toEqual([{ type: "PassPriority" }]);
    expect(usePassPress.getState().automatic).toBe(false);
    act(() => useUiStore.getState().releaseCardGestureHold(owner));
    expect(usePassPress.getState().automatic).toBe(true);
  } finally {
    act(() => {
      controller.dispose();
      useUiStore.getState().releaseCardGestureHold(owner);
      useGameStore.setState({ autoPassRecommended });
    });
  }
});

describe("Enter sends the shared Pass-turn request", () => {
  it.each(["Standard", "FullControl", "AutoPass"] as PriorityPassingMode[])("%s sends the unchanged raw request", async (mode) => {
    // Auto-pass lives in the engine; the base mode saved under it must not decide.
    usePreferencesStore.setState({
      priorityPassingMode: mode === "AutoPass" ? "SkipLowUseWindows" : mode,
    });
    mountSeat(0, seatState(0, mode === "AutoPass" ? { priority_passing_modes: { 0: mode } } : {}));

    pressEnterOnBoard();

    await vi.waitFor(() => expect(sent()).toEqual([{ type: "SetAutoPass", data: { mode: BASE_MODE } }]));
    expect(submitted()).toEqual([]);
  });

  it("Fewer stops sends the engine's own Pass turn submission, and no mode write or raw request", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    mountSeat(0, seatState(0));

    pressEnterOnBoard();

    await vi.waitFor(() => expect(submitted()).toEqual([PASS_TURN]));
    expect(sent()).toEqual([]);
  });

  it("reads the local seat's own request and mode in a three-seat game", async () => {
    // Seat 0 has an armed request; the local seat (2) has none, so Enter arms
    // seat 2's own request, with seat 2's saved mode.
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    mountSeat(2, seatState(2, { auto_pass: { 0: BASE_MODE } }));

    pressEnterOnBoard();

    await vi.waitFor(() => expect(submitted()).toEqual([PASS_TURN]));
    expect(sent()).toEqual([]);
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalledWith({ type: "CancelAutoPass" });
  });

  it("still cancels the local seat's armed request instead of sending a new one", () => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    // The engine's real envelope for a live own request (viewer 0).
    const env = passTurnEnvelopes.plainOwnRequest;
    mountSeat(env.viewer, seatState(env.viewer, { auto_pass: envelopeAutoPass(env) }), env.viewerInteraction);

    pressEnterOnBoard();

    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "CancelAutoPass" });
  });
});

describe("Enter and Escape follow the engine's cancel answer (its real envelopes), not the viewer's own auto_pass entry", () => {
  const CANCEL = { type: "CancelAutoPass" };
  const { heldOwnSeat, plainOwnRequest, delegatedController, delegatedControlled, armedNotHeld } = passTurnEnvelopes;
  const keys: Array<[string, () => void]> = [["Enter", pressEnterOnBoard], ["Escape", pressEscapeOnBoard]];

  function mountEnvelope(env: typeof heldOwnSeat, window = env.viewerInteraction.authorizedSubmitters[0] ?? env.viewer) {
    mountSeat(env.viewer, seatState(window, { auto_pass: envelopeAutoPass(env) }), env.viewerInteraction);
  }

  it.each(keys)("%s cancels a held own request", (_key, press) => {
    mountEnvelope(heldOwnSeat);
    press();
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith(CANCEL);
  });

  it.each(keys)("%s cancels a live request stopped at an opposing object", (_key, press) => {
    mountEnvelope(plainOwnRequest);
    press();
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith(CANCEL);
  });

  it.each(keys)("%s cancels an armed request after the window passed to the opponent (the viewer cannot submit, but can cancel)", (_key, press) => {
    mountEnvelope(armedNotHeld, 1);
    press();
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith(CANCEL);
  });

  it.each(keys)("%s: a controller cancels the request it installed for the seat it controls (its own entry is absent)", (_key, press) => {
    expect(envelopeAutoPass(delegatedController)).toEqual({});
    mountEnvelope(delegatedController, 1);
    press();
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith(CANCEL);
  });

  it.each(keys)("%s: the controlled seat does nothing: it cannot cancel the controller's request nor arm one", (_key, press) => {
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    // Whatever its own filtered auto_pass entry says, the engine's unauthorized
    // projection (not a submitter, nothing to cancel) decides.
    expect(envelopeAutoPass(delegatedControlled)).not.toEqual({});
    mountEnvelope(delegatedControlled, 1);
    press();
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
  });

  it("Enter: an authorized viewer with nothing to cancel still arms its request", () => {
    mountSeat(0, seatState(0), recommendedPassView("t", 0));

    pressEnterOnBoard();

    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "SetAutoPass", data: { mode: BASE_MODE } });
  });

  it("Enter: with no interaction published the engine decides, as before", () => {
    mountSeat(0, seatState(0), null);

    pressEnterOnBoard();

    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "SetAutoPass", data: { mode: BASE_MODE } });
  });

  // No emitted Two-Headed Giant fixture exists: these two rows keep a hand-built
  // view shaped like the real ones (cancel seat of the controlled teammate; the
  // unauthorized projection for the controlled teammate).
  it.each(keys)("%s (hand-built 2HG view): a teammate's controller cancels it; the controlled teammate does nothing", (_key, press) => {
    const twoHeadedGiant = (seat: number, auto_pass: GameState["auto_pass"]) => buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      active_player: seat,
      priority_player: seat,
      waiting_for: buildPriorityWaitingFor({ data: { player: seat } }),
      auto_pass,
    } as Partial<GameState>);

    mountSeat(2, twoHeadedGiant(3, {}), { ...delegatedController.viewerInteraction, authorizedSubmitters: [2], passTurnCancelSeats: [3] });
    press();
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith(CANCEL);

    vi.mocked(dispatchAction).mockClear();
    cleanup();
    document.body.replaceChildren();
    mountSeat(3, twoHeadedGiant(3, { 3: BASE_MODE }), { ...delegatedControlled.viewerInteraction, authorizedSubmitters: [2] });
    press();
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
  });
});

// The engine publishes `passTurnCancelSeats` for turn-boundary requests only; a
// seat's own Resolve All stays cancellable by both keys, in every mode.
describe("an armed Resolve All is still cancelled by Enter and Escape", () => {
  it.each([
    ["Enter", pressEnterOnBoard],
    ["Escape", pressEscapeOnBoard],
  ] as const)("%s cancels it when the engine publishes no Pass turn to cancel", (_key, press) => {
    mountSeat(
      0,
      seatState(0, { auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 1 } } }),
      recommendedPassView("t"),
    );

    press();

    expect(vi.mocked(dispatchAction).mock.calls).toEqual([[{ type: "CancelAutoPass" }]]);
  });
});

describe("Enter at a shortened shortcut (the engine's real envelopes)", () => {
  const { shortenedWindow, shortenedDiverged } = passWindowEnvelopes;

  function pressAt(env: typeof shortenedWindow) {
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    mountSeat(
      env.viewer,
      seatState(env.viewer, {
        derived: { pass_destination: env.passDestination, auto_pass_refusal: env.autoPassRefusal ?? undefined },
      }),
      env.viewerInteraction,
    );
    pressEnterOnBoard();
  }

  it("sends nothing while the seat must act differently", () => {
    pressAt(shortenedWindow);
    expect(sent()).toEqual([]);
  });

  it("sends Pass turn after the different action", async () => {
    pressAt(shortenedDiverged);
    await vi.waitFor(() => expect(sent()).toEqual([
      { type: "SetAutoPass", data: { mode: BASE_MODE } },
    ]));
  });
});

describe("Enter for a teammate with no manual pass left", () => {
  // CR 805.5a: a withheld pass is not a refused Pass turn.
  it("still sends Pass turn", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    mountSeat(0, seatState(0, { derived: { pass_destination: null } }));

    pressEnterOnBoard();

    await vi.waitFor(() => expect(sent()).toEqual([{ type: "SetAutoPass", data: { mode: BASE_MODE } }]));
  });
});

// The last step of the viewer's own turn: Space is the main button, Go to Next Turn, a one-time pass, as on main.
// End turn beside it sends the turn pass.
describe("Space in your own last step", () => {
  const lastStep = (owner: number, derived: object = {}) => seatState(0, {
    active_player: owner, phase: "End",
    derived: { turn: { owner: { type: "Individual", data: owner } }, pass_destination: { type: "NextTurn" }, pass_turn_submission: PASS_TURN, ...derived },
  } as Partial<GameState>);
  const pressSpace = () => act(() => {
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true }));
  });
  /** What Space sends, what the main button sends, and what End turn sends, each on the same state. */
  async function presses(state: GameState) {
    mountSeat(0, state);
    const out = [];
    const { container } = render(<ActionButton />);
    for (const press of [
      pressSpace,
      () => fireEvent.click(container.querySelector(".corner-action-primary")!),
      () => fireEvent.click(container.querySelector(".corner-action-turn")!),
    ]) {
      vi.mocked(dispatchAction).mockClear();
      vi.mocked(dispatchPassTurnInteraction).mockClear();
      // Each press is made later than a double press would be.
      forgetPassPresses();
      press();
      await act(async () => undefined);
      out.push({ sent: sent(), submitted: submitted() });
    }
    return out;
  }
  const plain = { sent: [{ type: "PassPriority" }], submitted: [] };

  it.each(["Standard", "FullControl"] as const)("%s: Space and Go to Next Turn pass once, End turn sends the turn pass", async (mode) => {
    usePreferencesStore.setState({ priorityPassingMode: mode });
    const turnPass = { sent: [{ type: "SetAutoPass", data: { mode: BASE_MODE } }], submitted: [] };
    expect(await presses(lastStep(0))).toEqual([plain, plain, turnPass]);
  });

  it("Fewer stops: Space and Go to Next Turn pass once, End turn sends the engine's own turn pass", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    expect(await presses(lastStep(0))).toEqual([plain, plain, { sent: [], submitted: [PASS_TURN] }]);
  });
});
