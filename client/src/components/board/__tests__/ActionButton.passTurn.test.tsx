import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, InteractionSubmission, PriorityPassingMode } from "../../../adapter/types";
import { dispatchAction, dispatchPassTurnInteraction } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
  recommendedPassView,
} from "../../../test/factories/gameStateFactory.ts";
import { createGameLoopController } from "../../../game/controllers/gameLoopController";
import { envelopeAutoPass, passTurnEnvelopes, passWindowEnvelopes, type PassTurnEnvelope } from "../../../test/factories/passTurnEnvelopes";
import { ActionButton } from "../ActionButton";
import { forgetPassPresses } from "../../../game/passPressState.ts";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

vi.mock("../../../game/dispatch.ts", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  const dispatchAction = vi.fn(async (_action: unknown) => undefined);
  const dispatchActionWithOutcome = vi.fn(async (action: unknown) => {
    await dispatchAction(action);
    return { status: "applied" } as const;
  });
  const dispatchPassTurnInteraction = vi.fn(async () => undefined);
  return { ...actual, dispatchAction, dispatchActionWithOutcome, dispatchPassTurnInteraction, dispatchResolveAll: vi.fn() };
});

const BASE_MODE = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } as const;
const initialMode = usePreferencesStore.getState().priorityPassingMode;
/** The engine's Pass turn submission for the viewer's decision. */
const PASS_TURN = {
  interactionId: "pass-turn.0.1" as InteractionSubmission["interactionId"],
  response: { type: "choose", data: { choiceId: "pass-turn.0.1.pass-turn" } },
} as InteractionSubmission;

/** Three seats; the local seat is `seat`, with priority in its own main phase. */
function priorityState(seat: number, extra: Partial<GameState> = {}): GameState {
  return buildGameState({
    players: buildPlayers([0, 1, 2]),
    seat_order: [0, 1, 2],
    active_player: seat,
    priority_player: seat,
    phase: "PreCombatMain",
    turn_decision_controller: seat,
    waiting_for: buildPriorityWaitingFor({ data: { player: seat } }),
    auto_pass: {},
    derived: { pass_destination: { type: "Step", data: "BeginCombat" }, pass_turn_submission: PASS_TURN },
    ...extra,
  } as Partial<GameState>);
}

function seatLocalPlayer(seat: number, state: GameState) {
  useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: false, actionPending: false });
  useGameStore.setState({
    gameMode: "online",
    gameState: state,
    waitingFor: state.waiting_for,
    legalActions: [],
    viewerInteraction: null,
  });
}

beforeEach(() => {
  vi.mocked(dispatchAction).mockClear();
  vi.mocked(dispatchPassTurnInteraction).mockClear();
});

afterEach(() => {
  cleanup();
  usePreferencesStore.setState({ priorityPassingMode: initialMode });
  useGameStore.setState({ viewerInteraction: null });
});

/** The actions sent, in order. */
const sent = () => vi.mocked(dispatchAction).mock.calls.map(([action]) => action);
/** The interaction submissions sent, in order. */
const submitted = () => vi.mocked(dispatchPassTurnInteraction).mock.calls.map((call) => call[0]);

describe("ActionButton secondary Pass sends the shared Pass-turn request", () => {
  it.each(["Standard", "FullControl", "AutoPass"] as PriorityPassingMode[])("%s sends the unchanged raw request", async (mode) => {
    // Auto-pass lives in the engine; the base mode saved under it must not decide.
    usePreferencesStore.setState({
      priorityPassingMode: mode === "AutoPass" ? "SkipLowUseWindows" : mode,
    });
    seatLocalPlayer(0, priorityState(0, mode === "AutoPass" ? { priority_passing_modes: { 0: mode } } : {}));
    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: "End turn" }));

    await vi.waitFor(() => expect(sent()).toEqual([{ type: "SetAutoPass", data: { mode: BASE_MODE } }]));
    expect(submitted()).toEqual([]);
  });

  it("Fewer stops sends the engine's own Pass turn submission, and no mode write or raw request", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    seatLocalPlayer(0, priorityState(0));
    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: "End turn" }));

    await vi.waitFor(() => expect(submitted()).toEqual([PASS_TURN]));
    expect(sent()).toEqual([]);
  });

  it("a third seat on Fewer stops sends its own engine submission, whatever the other seats use", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
    seatLocalPlayer(2, priorityState(2));
    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: "End turn" }));

    await vi.waitFor(() => expect(submitted()).toEqual([PASS_TURN]));
    expect(sent()).toEqual([]);
  });
});

describe("ActionButton while Pass turn is held for a response (the engine's real envelopes)", () => {
  // Held and armed windows draw one control with the same words: it cancels.
  const CANCEL = "Stop passing";
  const NOTE = "Passing…";
  const { heldOwnSeat, plainOwnRequest, delegatedController } = passTurnEnvelopes;

  /** The state a viewer's envelope describes: its seat, its filtered `auto_pass`,
   *  and the stack object the engine named (or an opposing Bolt when it named none). */
  function mountEnvelope(env: PassTurnEnvelope, extra: Partial<GameState> = {}, seats = [0, 1]) {
    const top = env.viewerInteraction.passTurnResponseTo ?? 1;
    const bolt = buildGameObject({ id: top, name: "Lightning Bolt" });
    const state = priorityState(env.viewer, {
      players: buildPlayers(seats),
      seat_order: seats,
      objects: { [top]: bolt },
      stack: [buildStackEntry({ id: top, source_id: top, controller: 1, kind: { type: "Spell", data: { card_id: top } } })],
      auto_pass: envelopeAutoPass(env),
      ...extra,
    });
    seatLocalPlayer(env.viewer, state);
    publish(env);
    return state;
  }

  function publish(env: PassTurnEnvelope) {
    useGameStore.setState({
      viewerInteraction: env.viewerInteraction,
      autoPassRecommended: env.viewerInteraction.autoPassRecommended,
    });
  }

  it("the held envelope is what the engine emits: not recommended, reason and own cancel seat together", () => {
    expect(heldOwnSeat.viewerInteraction.autoPassRecommended).toBe(false);
    expect(heldOwnSeat.viewerInteraction.passTurnResponseTo).toBeDefined();
    expect(heldOwnSeat.viewerInteraction.passTurnCancelSeats).toEqual([heldOwnSeat.viewer]);
    expect(Object.keys(envelopeAutoPass(heldOwnSeat))).toEqual([String(heldOwnSeat.viewer)]);
  });

  it("draws the real priority row with Stop passing when the engine publishes passTurnResponseTo", () => {
    mountEnvelope(heldOwnSeat);
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolve" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Resolve all" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Stop passing" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "End turn" })).not.toBeInTheDocument();
    expect(screen.queryByText(/Responding/)).not.toBeInTheDocument();
  });

  it("Stop passing cancels the held Pass turn", () => {
    mountEnvelope(heldOwnSeat);
    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: "Stop passing" }));

    expect(vi.mocked(dispatchAction).mock.calls).toEqual([[{ type: "CancelAutoPass" }]]);
  });

  it("offers Pass turn beside Resolve All while a spell is on the stack and nothing is armed", () => {
    mountEnvelope(plainOwnRequest, { auto_pass: {} });
    useGameStore.setState({ viewerInteraction: null });
    render(<ActionButton />);

    expect(screen.queryByRole("button", { name: "Stop passing" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "End turn" }));

    expect(vi.mocked(dispatchAction).mock.calls).toEqual([
      [{ type: "SetAutoPass", data: { mode: BASE_MODE } }],
    ]);
  });

  // The window the engine hands back from a loop is a priority window, with a
  // way to pass and a way to stop, and nothing that says it is still passing.
  it("draws the loop's handed-back window as the player's own decision", () => {
    mountEnvelope(passWindowEnvelopes.loopHandedBack);
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolve" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Stop passing" })).toBeEnabled();
    expect(screen.queryByText("Passing…")).not.toBeInTheDocument();
  });

  it("the primary button dispatches PassPriority, never CancelAutoPass", () => {
    mountEnvelope(heldOwnSeat);
    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: "Resolve" }));

    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "PassPriority" });
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalledWith({ type: "CancelAutoPass" });
  });

  it("an armed empty-stack window keeps its cancel button: the engine publishes no reason there", () => {
    mountEnvelope(plainOwnRequest, { stack: [], objects: {} });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: CANCEL })).toBeInTheDocument();
  });

  it("a live request stopped at an opposing object (no reason) keeps its cancel button, and clicking it cancels", () => {
    mountEnvelope(plainOwnRequest);
    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: CANCEL }));

    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "CancelAutoPass" });
  });

  it("keeps one stop control when the engine stops publishing the hold", () => {
    mountEnvelope(heldOwnSeat);
    render(<ActionButton />);
    expect(screen.getAllByRole("button", { name: CANCEL })).toHaveLength(1);
    expect(screen.queryByRole("button", { name: NOTE })).not.toBeInTheDocument();

    act(() => publish(plainOwnRequest));

    expect(screen.getByRole("button", { name: CANCEL })).toBeInTheDocument();
  });

  it("a Pass to my next turn request keeps its cancel button while nothing is held", () => {
    mountEnvelope(plainOwnRequest, {
      auto_pass: { [plainOwnRequest.viewer]: { type: "UntilTurnBoundary", until: "MyNextTurnStart" } },
    });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: CANCEL })).toBeInTheDocument();
  });

  it("a controller's own next-turn request does not hide the hold of the seat it controls", () => {
    // Seat 0 keeps its own "my next turn" request, controls seat 1 (CR 724.5) and
    // installed seat 1's request; seat 1's window holds for the stack object, and
    // the engine publishes the reason to its submitter, seat 0 (the real
    // controller envelope, whose filtered state has no entry for seat 0).
    const env = delegatedController;
    const state = mountEnvelope(env, {
      auto_pass: { 0: { type: "UntilTurnBoundary", until: "MyNextTurnStart" } },
      waiting_for: buildPriorityWaitingFor({ data: { player: 1 } }),
      priority_player: 1,
      turn_decision_controller: 0,
    });
    useGameStore.setState({ gameState: { ...state, derived: { ...state.derived, unique_authorized_submitter: 0 } } });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolve" })).toBeEnabled();
    expect(screen.getAllByRole("button", { name: CANCEL })).toHaveLength(1);
    expect(screen.queryByRole("button", { name: NOTE })).not.toBeInTheDocument();
  });

  it("the controlled seat gets no cancel button: the engine would withdraw nothing, so the status is a plain note", () => {
    // Seat 1 is controlled by seat 0 (CR 724.5). Its filtered state keeps the
    // controller's request under its own key; the engine publishes no cancel seats.
    const env = passTurnEnvelopes.delegatedControlled;
    expect(envelopeAutoPass(env)[env.viewer]).toBeDefined();
    const state = mountEnvelope(env, { turn_decision_controller: 0, active_player: env.viewer });
    useGameStore.setState({ gameState: { ...state, derived: { ...state.derived, unique_authorized_submitter: 0 } } });
    render(<ActionButton />);

    expect(screen.queryByRole("button", { name: CANCEL })).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(NOTE);
  });

  it("the submitter of its own request keeps the cancel button (armed, window passed to the opponent)", () => {
    mountEnvelope(passTurnEnvelopes.armedNotHeld);
    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: CANCEL }));

    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "CancelAutoPass" });
    // The note says what is happening; the button beneath it stops it.
    expect(screen.getByRole("status")).toHaveTextContent(NOTE);
  });

  it("the delegated controller gets the cancel button beside the real row when the request is not held", () => {
    // The controller's real envelope without the hold reason (a request the
    // engine stopped for another reason): cancel seat [1], no own entry.
    const { passTurnResponseTo: _held, ...unheld } = delegatedController.viewerInteraction;
    const env: PassTurnEnvelope = { ...delegatedController, viewerInteraction: unheld };
    const state = mountEnvelope(env, {
      waiting_for: buildPriorityWaitingFor({ data: { player: 1 } }),
      priority_player: 1,
      turn_decision_controller: 0,
    });
    useGameStore.setState({ gameState: { ...state, derived: { ...state.derived, unique_authorized_submitter: 0 } } });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolve" })).toBeEnabled();
    // The controller has no request of its own, so Pass turn is offered over
    // the spell as it is on an empty stack.
    expect(screen.getByRole("button", { name: "End turn" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: CANCEL }));
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "CancelAutoPass" });
  });

  it("the resolving-stack cancel button is unchanged", () => {
    mountEnvelope(plainOwnRequest, { auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 1 } } });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolving Stack..." })).toBeInTheDocument();
  });

  it("offers Pass turn alongside Resolve and the Full Control run's cancel, without another Resolve All", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    mountEnvelope(plainOwnRequest, {
      auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 1, policy: "Committed" } },
      derived: { pass_destination: { type: "Resolve" }, stack_run_pause: "FullControl", pass_turn_submission: PASS_TURN },
    });
    useGameStore.setState({ viewerInteraction: null });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: /^Resolve$/ })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Resolving Stack..." })).toBeEnabled();
    expect(screen.queryByRole("button", { name: /^Resolve all$/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Stop passing" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "End turn" }));
    await vi.waitFor(() => expect(sent()).toEqual([{ type: "SetAutoPass", data: { mode: BASE_MODE } }]));
    expect(submitted()).toEqual([]);
  });

  it("transitions from Stop passing beside Resolve All to Resolve beside the Full Control run's cancel", () => {
    mountEnvelope(heldOwnSeat);
    render(<ActionButton />);
    expect(screen.getByRole("button", { name: "Stop passing" })).toBeEnabled();
    expect(screen.getByRole("button", { name: /^Resolve all$/ })).toBeEnabled();

    act(() => {
      const state = useGameStore.getState().gameState!;
      useGameStore.setState({
        gameState: {
          ...state,
          auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 1, policy: "Committed" } },
          derived: { ...state.derived, pass_destination: { type: "Resolve" }, stack_run_pause: "FullControl" },
        },
        viewerInteraction: null,
      });
    });

    expect(screen.queryByRole("button", { name: "Stop passing" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Resolve all$/ })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Resolve$/ })).toBeEnabled();
    expect(screen.getByRole("button", { name: "End turn" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Resolving Stack..." }));
    expect(sent()).toEqual([{ type: "CancelAutoPass" }]);
  });

  it.each(["Standard", "FullControl", "AutoPass", "SkipLowUseWindows"] as PriorityPassingMode[])(
    "%s: held and not held each draw exactly one stop control",
    (mode) => {
      usePreferencesStore.setState({
        priorityPassingMode: mode === "AutoPass" ? "Standard" : mode,
      });
      const engineMode = (viewer: number): Partial<GameState> =>
        mode === "AutoPass" ? { priority_passing_modes: { [viewer]: mode } } : {};
      mountEnvelope(heldOwnSeat, engineMode(heldOwnSeat.viewer));
      const { unmount } = render(<ActionButton />);
      expect(screen.getByRole("button", { name: "Resolve" })).toBeInTheDocument();
      expect(screen.getAllByRole("button", { name: CANCEL })).toHaveLength(1);
      expect(screen.queryByRole("button", { name: NOTE })).not.toBeInTheDocument();
      unmount();

      mountEnvelope(plainOwnRequest, engineMode(plainOwnRequest.viewer));
      render(<ActionButton />);
      expect(screen.getByRole("button", { name: CANCEL })).toBeInTheDocument();
    },
  );

  it("three seats: other seats' requests change nothing; only the viewer's own envelope decides", () => {
    // The viewer is seat 0; seats 1 and 2 are armed too, which its filtered
    // state never carries and must not matter.
    mountEnvelope(heldOwnSeat, {
      auto_pass: { ...envelopeAutoPass(heldOwnSeat), 1: BASE_MODE, 2: BASE_MODE },
    }, [0, 1, 2]);
    const first = render(<ActionButton />);
    expect(screen.getByRole("button", { name: "Resolve" })).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: CANCEL })).toHaveLength(1);
    expect(screen.queryByRole("button", { name: NOTE })).not.toBeInTheDocument();
    first.unmount();

    mountEnvelope(plainOwnRequest, {
      auto_pass: { ...envelopeAutoPass(plainOwnRequest), 1: BASE_MODE, 2: BASE_MODE },
    }, [0, 1, 2]);
    render(<ActionButton />);
    expect(screen.getByRole("button", { name: CANCEL })).toBeInTheDocument();
  });

  describe("with the automatic submission controller mounted", () => {
    function mountController() {
      const controller = createGameLoopController({ mode: "online" });
      controller.start();
      return controller;
    }

    beforeEach(() => {
      vi.useFakeTimers();
      // The beat attaches handlers to the submission's promise.
      vi.mocked(dispatchAction).mockResolvedValue(undefined);
    });
    afterEach(() => vi.useRealTimers());

    it("never passes a window the engine holds for a response, however long it waits", async () => {
      mountEnvelope(heldOwnSeat);
      render(<ActionButton />);
      const controller = mountController();

      await vi.advanceTimersByTimeAsync(10_000);

      expect(screen.getByRole("button", { name: "Resolve" })).toBeEnabled();
      expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
      controller.dispose();
    });

    it("never passes a live request the engine stopped without a reason either", async () => {
      mountEnvelope(plainOwnRequest);
      render(<ActionButton />);
      const controller = mountController();

      await vi.advanceTimersByTimeAsync(10_000);

      expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
      controller.dispose();
    });

    it("the same controller does pass a window the engine would pass (hand-built control for a non-vacuous mount)", async () => {
      mountEnvelope(heldOwnSeat);
      useGameStore.setState({ viewerInteraction: recommendedPassView("t"), autoPassRecommended: true });
      render(<ActionButton />);
      const controller = mountController();

      await vi.advanceTimersByTimeAsync(1_000);

      expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith(
        { type: "PassPriority" },
        0,
        { automated: true, onCardGestureDrop: expect.any(Function) },
      );
      controller.dispose();
    });

    it("a click on the held window's primary button is the only pass that is sent", async () => {
      mountEnvelope(heldOwnSeat);
      render(<ActionButton />);
      const controller = mountController();

      fireEvent.click(screen.getByRole("button", { name: "Resolve" }));
      await vi.advanceTimersByTimeAsync(10_000);

      expect(vi.mocked(dispatchAction).mock.calls).toEqual([[{ type: "PassPriority" }]]);
      controller.dispose();
    });
  });
});

describe("ActionButton at a shortened shortcut (the engine's real envelopes)", () => {
  const { shortenedWindow, shortenedDiverged } = passWindowEnvelopes;

  function mount(env: typeof shortenedWindow) {
    const state = priorityState(env.viewer, {
      players: buildPlayers([0, 1]),
      seat_order: [0, 1],
      stack: [buildStackEntry({ id: 1, controller: 0 })],
      derived: { pass_destination: env.passDestination, auto_pass_refusal: env.autoPassRefusal ?? undefined },
    });
    seatLocalPlayer(env.viewer, state);
    useGameStore.setState({ viewerInteraction: env.viewerInteraction });
    render(<ActionButton />);
  }

  it("withholds Pass turn from the seat that must act differently", () => {
    mount(shortenedWindow);
    const button = screen.getByRole("button", { name: "End turn" });
    expect(button).toBeDisabled();
    fireEvent.click(button);
    expect(sent()).toEqual([]);
  });

  it("offers it again after the different action", () => {
    mount(shortenedDiverged);
    expect(screen.getByRole("button", { name: "End turn" })).toBeEnabled();
  });
});

describe("ActionButton for a teammate with no manual pass left", () => {
  // CR 805.5a: the engine withholds the pass (`pass_destination: null`) without
  // refusing the request, so arming stays open.
  it("still offers Pass turn", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    seatLocalPlayer(0, priorityState(0, { derived: { pass_destination: null } }));
    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: "End turn" }));

    await vi.waitFor(() => expect(sent()).toEqual([{ type: "SetAutoPass", data: { mode: BASE_MODE } }]));
  });
});

describe("End turn while its own look is still fading", () => {
  it.each([false, true])("takes a press over an interrupted fade and caps outgoing layers (interrupt again: %s)", (interruptAgain) => {
    const speed = usePreferencesStore.getState().animationSpeedMultiplier;
    const pace = useAnimationStore.getState().pace;
    const animate = vi.spyOn(Element.prototype, "animate").mockImplementation(() => ({
      playState: "running",
      cancel: vi.fn(),
      finished: new Promise<Animation>(() => {}),
      effect: { getComputedTiming: () => ({ progress: 0.25 }) },
    }) as unknown as Animation);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    try {
      useAnimationStore.setState({ pace: null });
      usePreferencesStore.setState({ priorityPassingMode: "Standard", animationSpeedMultiplier: 1 });
      seatLocalPlayer(0, priorityState(0));
      render(<ActionButton />);
      const pictures = () => Array.from(document.querySelectorAll<HTMLElement>(".corner-action-fading > *"))
        .filter((picture) => picture.textContent?.includes("End turn"));

      // An action goes to the server and stays out longer than the panel's hold, so End turn dims, and the answer
      // comes while the first picture still shows.
      act(() => useMultiplayerStore.setState({ actionPending: true }));
      act(() => { vi.advanceTimersByTime(300); });
      const [first] = pictures();
      expect(first).toBeDefined();
      // The fade is faked, so the strength it would show by now is written out: the lit look is partly gone.
      first.style.opacity = "0.4";
      act(() => useMultiplayerStore.setState({ actionPending: false }));
      const [second] = pictures();
      expect(second).toBeDefined();
      expect(second).not.toBe(first);

      // The fade is faked, so the strength it would show at this point is written out.
      second.style.opacity = "0.4";
      const endTurn = screen.getByRole("button", { name: "End turn" });
      fireEvent.pointerDown(endTurn, { clientX: 0, clientY: 0 });
      fireEvent.click(endTurn, { detail: 1 });
      expect(sent()).toEqual([{ type: "SetAutoPass", data: { mode: BASE_MODE } }]);

      if (interruptAgain) {
        act(() => useMultiplayerStore.setState({ actionPending: true }));
        act(() => { vi.advanceTimersByTime(300); });
        const [third] = pictures();
        expect(third).toBeDefined();
        expect(third).not.toBe(second);
        expect(third.querySelectorAll("[data-corner-over]")).toHaveLength(1);
      }
    } finally {
      vi.useRealTimers();
      animate.mockRestore();
      usePreferencesStore.setState({ animationSpeedMultiplier: speed });
      useAnimationStore.setState({ pace });
    }
  });

  it("moves once when the server answers within the panel's hold", () => {
    const speed = usePreferencesStore.getState().animationSpeedMultiplier;
    const pace = useAnimationStore.getState().pace;
    const animate = vi.spyOn(Element.prototype, "animate").mockImplementation(() => ({
      playState: "running",
      cancel: vi.fn(),
      finished: new Promise<Animation>(() => {}),
      effect: { getComputedTiming: () => ({ progress: 0.25 }) },
    }) as unknown as Animation);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    try {
      useAnimationStore.setState({ pace: null });
      usePreferencesStore.setState({ priorityPassingMode: "Standard", animationSpeedMultiplier: 1 });
      seatLocalPlayer(0, priorityState(0));
      render(<ActionButton />);
      const pictures = () => document.querySelectorAll(".corner-action-fading > *").length;

      // A press that the server answers a few frames later draws nothing in between: the dimmed look never commits.
      act(() => useMultiplayerStore.setState({ actionPending: true }));
      act(() => { vi.advanceTimersByTime(40); });
      expect(pictures()).toBe(0);
      expect(screen.getByRole("button", { name: "End turn" })).toBeEnabled();
      act(() => useMultiplayerStore.setState({ actionPending: false }));
      act(() => { vi.advanceTimersByTime(200); });
      expect(pictures()).toBe(0);
    } finally {
      vi.useRealTimers();
      animate.mockRestore();
      usePreferencesStore.setState({ animationSpeedMultiplier: speed });
      useAnimationStore.setState({ pace });
    }
  });

  /** Runs `body` with a faked, never-ending movement and fake timers, at the given animation speed. */
  function withFakeMotion(speedMultiplier: number, body: () => void) {
    const speed = usePreferencesStore.getState().animationSpeedMultiplier;
    const pace = useAnimationStore.getState().pace;
    const animate = vi.spyOn(Element.prototype, "animate").mockImplementation(() => ({
      playState: "running",
      cancel: vi.fn(),
      finished: new Promise<Animation>(() => {}),
      effect: { getComputedTiming: () => ({ progress: 0.25 }) },
    }) as unknown as Animation);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    try {
      useAnimationStore.setState({ pace: null });
      usePreferencesStore.setState({ priorityPassingMode: "Standard", animationSpeedMultiplier: speedMultiplier });
      body();
    } finally {
      vi.useRealTimers();
      animate.mockRestore();
      usePreferencesStore.setState({ animationSpeedMultiplier: speed });
      useAnimationStore.setState({ pace });
    }
  }

  it("cross-fades new words over the whole movement, never less than half there", () => {
    withFakeMotion(1, () => {
      seatLocalPlayer(0, priorityState(0));
      render(<ActionButton />);
      const main = () => document.querySelector<HTMLElement>('[data-corner-slot="main"]')!;
      const frames = (of: Element) => vi.mocked(of.animate).mock.calls
        .flatMap(([keyframes], i) => vi.mocked(of.animate).mock.contexts[i] === of ? [keyframes as Keyframe[]] : []);

      act(() => seatLocalPlayer(0, priorityState(1)));
      act(() => { vi.advanceTimersByTime(2500); });
      expect(main()).toHaveTextContent("Waiting");
      vi.mocked(main().animate).mockClear();
      act(() => seatLocalPlayer(0, priorityState(0)));
      expect(main()).toHaveTextContent("Go to Combat");

      const picture = document.querySelector(".corner-action-fading > *")!;
      const fade = frames(picture).at(-1)!.map((frame) => Number(frame.opacity));
      // Even, to the end: at half time the old words are still half there.
      expect(fade).toEqual(fade.map((_, i) => 1 - i / (fade.length - 1)));
      const reveal = frames(main().querySelector("[data-corner-label]")!).at(-1)!;
      expect(reveal.map((frame) => Number(frame.opacity))).toEqual([0.5, 1, 1]);
    });
  });

  it("turns back from Waiting out of what is on screen when the answer comes as the word appears", () => {
    withFakeMotion(1, () => {
      seatLocalPlayer(0, priorityState(0));
      render(<ActionButton />);
      const main = () => document.querySelector<HTMLElement>('[data-corner-slot="main"]')!;
      const picture = () => Array.from(document.querySelectorAll<HTMLElement>(".corner-action-fading > *"))
        .find((each) => each.dataset.cornerWas !== "endTurn")!;

      act(() => seatLocalPlayer(0, priorityState(1)));
      act(() => { vi.advanceTimersByTime(999); });
      expect(main()).not.toHaveTextContent("Waiting");
      act(() => { vi.advanceTimersByTime(1); });
      expect(main()).toHaveTextContent("Waiting");
      // The fade is faked, so the strength the old look would show 50 ms on is written out.
      picture().style.opacity = "0.69";
      act(() => { vi.advanceTimersByTime(50); });
      act(() => seatLocalPlayer(0, priorityState(0)));

      expect(main()).toHaveTextContent("Go to Combat");
      const under = picture(), over = under.querySelector<HTMLElement>("[data-corner-over]")!;
      // The picture that fades now is the whole of what showed: Waiting, with the old look still over it.
      expect(under.querySelector(":scope > [data-corner-label]")).toHaveTextContent("Waiting");
      expect(over).toHaveTextContent("Go to Combat");
      expect(over.style.opacity).toBe("0.69");
    });
  });

  it("takes no press, by pointer or keyboard, on the buttons it holds", () => {
    withFakeMotion(1, () => {
      seatLocalPlayer(0, priorityState(0));
      render(<ActionButton />);

      act(() => useMultiplayerStore.setState({ actionPending: true }));
      act(() => { vi.advanceTimersByTime(40); });
      const endTurn = screen.getByRole("button", { name: "End turn" });
      expect(endTurn).toBeEnabled();
      // Enter or Space on the focused button arrives as a click with no pointer behind it (detail 0).
      fireEvent.click(endTurn);
      fireEvent.pointerDown(endTurn, { clientX: 0, clientY: 0 });
      fireEvent.click(endTurn, { detail: 1 });
      expect(sent()).toEqual([]);
    });
  });

  it("takes no press that began on a held button, even when it ends after the hold", () => {
    withFakeMotion(1, () => {
      seatLocalPlayer(0, priorityState(0));
      render(<ActionButton />);

      act(() => useMultiplayerStore.setState({ actionPending: true }));
      act(() => { vi.advanceTimersByTime(40); });
      fireEvent.pointerDown(screen.getByRole("button", { name: "End turn" }), { clientX: 0, clientY: 0 });
      // A keyboard activation in between (no pointer behind it) does not end the pointer's press.
      fireEvent.click(screen.getByRole("button", { name: "End turn" }));
      // The server answers within the hold with the same buttons, and the press ends afterwards.
      act(() => useMultiplayerStore.setState({ actionPending: false }));
      act(() => { vi.advanceTimersByTime(200); });
      const endTurn = screen.getByRole("button", { name: "End turn" });
      expect(endTurn).toBeEnabled();
      fireEvent.click(endTurn, { detail: 1 });
      expect(sent()).toEqual([]);
      // The next press acts.
      fireEvent.pointerDown(endTurn, { clientX: 0, clientY: 0 });
      fireEvent.click(endTurn, { detail: 1 });
      expect(sent()).toEqual([{ type: "SetAutoPass", data: { mode: BASE_MODE } }]);
    });
  });

  it("brings the buttons' own colour transition back at once when motion is turned off", () => {
    withFakeMotion(1, () => {
      seatLocalPlayer(0, priorityState(0));
      render(<ActionButton />);
      const panel = document.querySelector(".corner-action-panel");

      act(() => useMultiplayerStore.setState({ actionPending: true }));
      act(() => { vi.advanceTimersByTime(300); });
      expect(panel).toHaveAttribute("data-corner-moving");
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 0 }));
      expect(panel).not.toHaveAttribute("data-corner-moving");
    });
  });

  it("changes nothing for a moment and then disables the same buttons, with motion off too", () => {
    withFakeMotion(0, () => {
      seatLocalPlayer(0, priorityState(0));
      render(<ActionButton />);

      act(() => useMultiplayerStore.setState({ actionPending: true }));
      expect(document.querySelector(".corner-action-panel")).toHaveAttribute("data-corner-held");
      const both = () => ["End turn", "Go to Combat"].map((name) => screen.getByRole("button", { name }));
      // Switched off by attribute: `disabled` would take the focus from the button that was pressed.
      for (const button of both()) {
        expect(button).toBeEnabled();
        expect(button).toHaveAttribute("aria-disabled", "true");
        expect(button).toHaveAttribute("data-corner-still");
      }
      act(() => { vi.advanceTimersByTime(260); });
      for (const button of both()) {
        expect(button).toHaveAttribute("aria-disabled", "true");
        expect(button).not.toHaveAttribute("data-corner-still");
      }
    });
  });

  it("stands the buttons' own colour transition down only while a movement runs", () => {
    withFakeMotion(1, () => {
      seatLocalPlayer(0, priorityState(0));
      const { rerender } = render(<ActionButton />);
      const panel = document.querySelector(".corner-action-panel");

      // Drawn again with the same buttons: nothing moves, so hover and focus keep their transition.
      rerender(<ActionButton />);
      expect(panel).not.toHaveAttribute("data-corner-moving");

      // The buttons change (the press outlasts the hold): down for the movement, back when it ends.
      act(() => useMultiplayerStore.setState({ actionPending: true }));
      act(() => { vi.advanceTimersByTime(300); });
      expect(panel).toHaveAttribute("data-corner-moving");
      act(() => { vi.advanceTimersByTime(1000); });
      expect(panel).not.toHaveAttribute("data-corner-moving");
    });
  });
});
