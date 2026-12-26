import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState } from "../../../adapter/types";
import type { InteractionChoiceId, InteractionId } from "../../../adapter/generated/interaction";
import { createGameLoopController } from "../../../game/controllers/gameLoopController";
import { dispatchAction, dispatchPassTurnInteraction, dispatchResolveAll, isAutomaticPassInFlight } from "../../../game/dispatch.ts";
import { DOUBLE_PRESS_MS, passWindowKey } from "../../../game/passPress.ts";
import { forgetPassPresses, publishPassDecision, usePassPress } from "../../../game/passPressState.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts";
import { useAnimationStore } from "../../../stores/animationStore";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { newCardGestureHoldOwner, useUiStore } from "../../../stores/uiStore";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPassOffer, buildPlayers, buildPriorityWaitingFor, buildStackEntry, recommendedPassView } from "../../../test/factories/gameStateFactory.ts";
import { envelopeAutoPass, passTurnEnvelopes } from "../../../test/factories/passTurnEnvelopes";
import { ActionButton } from "../ActionButton";

vi.mock("../../../game/dispatch.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../game/dispatch.ts")>();
  return {
    ...actual,
    dispatchAction: vi.fn<typeof actual.dispatchAction>(),
    dispatchPassTurnInteraction: vi.fn<typeof actual.dispatchPassTurnInteraction>(),
    dispatchResolveAll: vi.fn<typeof actual.dispatchResolveAll>(),
    isAutomaticPassInFlight: vi.fn<typeof actual.isAutomaticPassInFlight>(),
  };
});

/** Answers the pass on its way. */
let answer: () => void = () => {};
const mode = usePreferencesStore.getState().priorityPassingMode;
let seq = 100;

/** Seat 0 of three on its own turn; `holder` has priority over `stack` spells. */
function board(holder: number, stack = 0): GameState {
  const spells = Array.from({ length: stack }, (_, i) => buildGameObject({ id: 900 + i, zone: "Stack" }));
  return buildGameState({
    players: buildPlayers([0, 1, 2]), seat_order: [0, 1, 2], active_player: 0, priority_player: holder, phase: "PreCombatMain", turn_decision_controller: 0,
    objects: Object.fromEntries([buildGameObject({ id: 1 }), ...spells].map((object) => [object.id, object])),
    stack: spells.map((spell) => buildStackEntry({ id: spell.id, source_id: spell.id, controller: 0 })),
    waiting_for: buildPriorityWaitingFor({ data: { player: holder } }), auto_pass: {},
    derived: { pass_destination: holder === 0 ? (stack ? { type: "Resolve" } : { type: "Step", data: "BeginCombat" }) : null },
  });
}

function attack(): GameState {
  return {
    ...board(0), phase: "DeclareAttackers",
    waiting_for: { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: [1], valid_attack_targets: [{ type: "Player", data: 1 }] } },
  };
}
/** The game commits a new board. */
const commit = (state: GameState, recommended = false) => act(() => useGameStore.setState({
  gameMode: "ai", gameState: state, waitingFor: state.waiting_for, legalActions: [], viewerInteraction: null, autoPassRecommended: recommended, lastCommittedSeq: ++seq,
}));
const later = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });
const setAutomaticPass = (automatic: boolean) => usePassPress.setState({ automatic });
const settle = () => act(async () => { answer(); await Promise.resolve(); await Promise.resolve(); });
/** Switched off, whether by the wait (which keeps the focus) or for good. */
const off = (button: HTMLElement = main()) => button.matches(':disabled, [aria-disabled="true"]');
/** Drawn switched off; a button may take nothing for a moment before it looks it. */
const dim = (button: HTMLElement = main()) => button.matches(':disabled, [aria-disabled="true"]:not([data-corner-still])');
/** Everything on a button that the eye sees. */
const look = (button: HTMLElement = main()) => [button.dataset.cornerFace, button.className, button.textContent, dim(button)];
const sent = () => vi.mocked(dispatchAction).mock.calls.map(([action]) => action.type);
const passes = () => vi.mocked(dispatchAction).mock.calls.filter(([action]) => action.type === "PassPriority").length;
const main = () => document.querySelector<HTMLButtonElement>('[data-corner-slot="main"]')!;
const down = () => fireEvent.pointerDown(main(), { clientX: 0, clientY: 0 });
const up = (detail = 1) => fireEvent.click(main(), { detail });
const press = (detail = 1) => { down(); up(detail); };
const space = (repeat = false) => fireEvent.keyDown(document.body, { key: " ", code: "Space", repeat });

function Page() {
  useKeyboardShortcuts();
  return <ActionButton />;
}
/** The three ways to pass, each as one whole press. */
const ways: [string, () => void][] = [["click or tap", () => press()], ["Space", () => { space(); fireEvent.keyUp(document.body, { key: " ", code: "Space" }); }]];

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  vi.setSystemTime?.(0);
  vi.mocked(dispatchAction).mockReset().mockImplementation(() => new Promise<void>((resolve) => { answer = resolve; }));
  vi.mocked(dispatchResolveAll).mockReset().mockResolvedValue(undefined);
  vi.mocked(isAutomaticPassInFlight).mockReset().mockReturnValue(false);
  usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, actionPending: false });
  commit(board(0));
  render(<Page />);
  later(1000);
});
afterEach(() => {
  cleanup();
  forgetPassPresses();
  vi.useRealTimers();
  usePreferencesStore.setState({ priorityPassingMode: mode });
});

describe("one press passes one window", () => {
  it("keeps the last label and drops presses until the controller answers the new offer", () => {
    act(() => publishPassDecision(passWindowKey(useGameStore.getState()), false));
    expect(main()).toHaveTextContent("Go to Combat");

    commit(board(0, 1));
    later(1200);
    expect(main()).toHaveTextContent("Go to Combat");
    expect(off()).toBe(true);
    space();
    fireEvent.keyUp(document.body, { key: " ", code: "Space" });
    down();
    expect(passes()).toBe(0);

    later(20);
    act(() => publishPassDecision(passWindowKey(useGameStore.getState()), false));
    expect(main()).toHaveTextContent(/^Resolve$/);
    expect(off()).toBe(false);
    up();
    expect(passes()).toBe(0);
    space();
    expect(passes()).toBe(1);
  });

  it.each([0, 2])("keeps Resolve while an opponent's pass is presenting the resolution (next seat %i)", async (nextSeat) => {
    commit(board(0, 2));
    press();
    commit(board(1, 2));
    await settle();
    later(750);
    const resolved = board(nextSeat, 1);
    try {
      act(() => useAnimationStore.getState().setAnimationNewState(resolved));
      later(250);
      expect(main()).toHaveTextContent(/^Resolve$/);
      expect([off(), dim()]).toEqual([true, true]);
      later(950);
      expect(main()).toHaveTextContent(/^Resolve$/);
      expect(dim()).toBe(true);
      commit(resolved);
      act(() => useAnimationStore.getState().setAnimationNewState(null));
      if (nextSeat === 0) {
        expect(off()).toBe(false);
      } else {
        expect(main()).toHaveTextContent(/^Resolve$/);
        expect(dim()).toBe(true);
        later(1000);
        expect(main()).toHaveTextContent(/^Waiting$/);
      }
    } finally {
      act(() => useAnimationStore.getState().setAnimationNewState(null));
    }
  });

  it.each(ways)("the second half of a double press never lands on a window that came at once (%s)", async (_, pass) => {
    pass();
    expect(passes()).toBe(1);
    // The answer and the next window are there before the finger comes down again.
    commit(board(0, 1));
    await settle();
    later(120);
    pass();
    expect(passes()).toBe(1);
    // A separate press counts from here on.
    later(DOUBLE_PRESS_MS - 120);
    pass();
    expect(passes()).toBe(2);
  });

  it("four calm presses resolve four spells, though the browser counts them as one long click", async () => {
    commit(board(0, 5));
    later(1000);
    for (let n = 1; n <= 4; n++) {
      press(n);
      commit(board(0, 5 - n));
      await settle();
      later(DOUBLE_PRESS_MS);
      expect(passes()).toBe(n);
    }
  });

  it("a press that began before the window was there does not pass it", async () => {
    press();
    later(400);
    down();
    commit(board(0, 1));
    await settle();
    later(20);
    up();
    expect(passes()).toBe(1);
  });

  it("drops a press across two Resolve choices of the same interaction", () => {
    commit(board(0, 2));
    act(() => useGameStore.setState({ viewerInteraction: recommendedPassView("before") }));
    expect(main()).toHaveTextContent(/^Resolve$/);
    expect(off()).toBe(false);
    down();
    later(20);
    // The choice is the only part of the offer that changes under the finger.
    act(() => useGameStore.setState({ viewerInteraction: recommendedPassView("after") }));
    expect(main()).toHaveTextContent(/^Resolve$/);
    expect(off()).toBe(false);
    up();
    expect(passes()).toBe(0);
    press();
    expect(passes()).toBe(1);
  });

  it("does not let a touch on the new Resolve offer replace the held mouse press", () => {
    const pointer = (type: string, pointerId: number, pointerType: string) =>
      fireEvent(main(), new PointerEvent(type, { bubbles: true, cancelable: true, detail: 1, pointerId, pointerType }));
    commit(board(0, 2));
    act(() => useGameStore.setState({ viewerInteraction: recommendedPassView("before") }));
    pointer("pointerdown", 1, "mouse");
    later(20);

    act(() => useGameStore.setState({ viewerInteraction: recommendedPassView("after") }));
    expect(main()).toHaveTextContent(/^Resolve$/);
    expect(off()).toBe(false);
    pointer("pointerdown", 2, "touch");
    pointer("pointerup", 1, "mouse");
    pointer("click", 1, "mouse");
    expect(sent()).toEqual([]);

    pointer("pointercancel", 2, "touch");
    pointer("pointerdown", 1, "mouse");
    pointer("pointerup", 1, "mouse");
    pointer("click", 1, "mouse");
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });
  });

  it("draws the controller's live pass decision through Full Control, a card hold and exhausted retries", async () => {
    const controller = createGameLoopController({ mode: "local" });
    const owner = newCardGestureHoldOwner();
    vi.mocked(dispatchAction).mockRejectedValue(new Error("pass refused"));
    try {
      commit(board(0, 1), true);
      act(() => controller.start());
      expect(usePassPress.getState().automaticWindow).toBe(passWindowKey(useGameStore.getState()));
      expect(off()).toBe(true);

      // Only the preference changes. The engine offer has not moved.
      act(() => usePreferencesStore.setState({ priorityPassingMode: "FullControl" }));
      expect(usePassPress.getState().automatic).toBe(false);
      expect(off()).toBe(false);
      act(() => usePreferencesStore.setState({ priorityPassingMode: "Standard" }));
      expect(off()).toBe(true);

      act(() => useUiStore.getState().acquireCardGestureHold(owner));
      expect(off()).toBe(false);
      later(1000);
      expect(passes()).toBe(0);
      act(() => useUiStore.getState().releaseCardGestureHold(owner));
      expect(off()).toBe(true);

      await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
      expect(passes()).toBe(3);
      expect(off()).toBe(false);
      expect(main()).toHaveTextContent(/^Resolve$/);
    } finally {
      act(() => controller.dispose());
      act(() => useUiStore.getState().releaseCardGestureHold(owner));
    }
  });

  it.each(["card on the table", "card lifted"])("keeps the in-flight automatic pass disabled in Full Control (%s)", async (gesture) => {
    const controller = createGameLoopController({ mode: "local" });
    const owner = newCardGestureHoldOwner();
    const speed = usePreferencesStore.getState().animationSpeedMultiplier;
    try {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 0 }));
      commit({ ...board(0, 1), derived: buildPassOffer({ type: "Resolve" }) }, true);
      act(() => controller.start());
      later(1);
      expect(passes()).toBe(1);
      expect(dispatchAction).toHaveBeenLastCalledWith({ type: "PassPriority" }, 0, {
        automated: true, onCardGestureDrop: expect.any(Function),
      });
      vi.mocked(isAutomaticPassInFlight).mockReturnValue(true);

      act(() => usePreferencesStore.setState({ priorityPassingMode: "FullControl" }));
      if (gesture === "card lifted") act(() => useUiStore.getState().acquireCardGestureHold(owner));
      expect(usePassPress.getState().automatic).toBe(true);
      expect(off()).toBe(true);
      press();
      expect(passes()).toBe(1);

      vi.mocked(isAutomaticPassInFlight).mockReturnValue(false);
      await settle();
      expect(usePassPress.getState().automatic).toBe(false);
      commit(board(0, 1), true);
      expect(off()).toBe(false);
      later(250);
      press();
      expect(passes()).toBe(2);
    } finally {
      act(() => controller.dispose());
      act(() => useUiStore.getState().releaseCardGestureHold(owner));
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: speed }));
    }
  });

  it("refreshes the automatic pass decision when the multiplayer seat changes", () => {
    const controller = createGameLoopController({ mode: "online" });
    const state: GameState = { ...board(1), derived: buildPassOffer() };
    commit(state, true);
    act(() => useGameStore.setState({ gameMode: "online" }));
    try {
      act(() => controller.start());
      expect(usePassPress.getState().automatic).toBe(false);

      act(() => useMultiplayerStore.setState({ activePlayerId: 1 }));
      expect(usePassPress.getState().automatic).toBe(true);
      act(() => useMultiplayerStore.setState({ activePlayerId: 0 }));
      expect(usePassPress.getState().automatic).toBe(false);
    } finally {
      act(() => controller.dispose());
    }
  });

  it("a key that went down before the window was there does not pass it when it is let go", () => {
    // Reached by Tab, the button owns its keys: the page's Space does not pass.
    fireEvent.keyDown(document.body, { key: "Tab", code: "Tab" });
    expect(main()).toHaveTextContent("Go to Combat");
    main().focus();
    expect(keyDown(main(), " ")).toBe(true);
    // Another key meanwhile changes nothing about when this one went down.
    fireEvent.keyDown(main(), { key: "Shift", code: "ShiftLeft" });
    fireEvent.keyUp(main(), { key: "Shift", code: "ShiftLeft" });
    later(20);
    // A new commit replaces the pass window while keeping the button's label.
    commit(board(0));
    later(400);
    expect(main()).toHaveTextContent("Go to Combat");
    // The window changed under the held key: its release is refused outright.
    expect(keyUp(main(), " ")).toBe(false);
    expect(passes()).toBe(0);
    expect(keyDown(main(), " ")).toBe(true);
    expect(keyUp(main(), " ")).toBe(true);
    expect(passes()).toBe(1);
  });

  /** As a browser does it: Enter clicks when it goes down and Space when it is let go, unless the page refuses that event. */
  const keyDown = (button: HTMLElement, key: string, repeat = false) => {
    const taken = fireEvent.keyDown(button, { key, code: key === " " ? "Space" : key, repeat });
    if (taken && key === "Enter") fireEvent.click(button, { detail: 0 });
    return taken;
  };
  const keyUp = (button: HTMLElement, key: string) => {
    const taken = fireEvent.keyUp(button, { key, code: key === " " ? "Space" : key });
    if (taken && key === " ") fireEvent.click(button, { detail: 0 });
    later(0);
    return taken;
  };
  const endTurn = () => document.querySelector<HTMLButtonElement>('button[data-corner-press="endTurn"]')!;

  it.each([["alone", ""], ["with Shift pressed meanwhile", "Shift"], ["with Enter pressed meanwhile", "Enter"]])("a key that went down on a held End turn does not end the turn when it is let go (%s)", async (_, other) => {
    // Reached by Tab, the page's Space belongs to the focused button.
    fireEvent.keyDown(document.body, { key: "Tab", code: "Tab" });
    main().focus();
    keyDown(main(), " ");
    keyUp(main(), " ");
    expect(sent()).toEqual(["PassPriority"]);
    endTurn().focus();
    expect(endTurn()).toHaveAttribute("aria-disabled", "true");
    // The key goes down while End turn is held, and is let go once the viewer's next window is there.
    // Refused in each event: browsers differ in which one makes the click.
    expect(keyDown(endTurn(), " ")).toBe(false);
    if (other) { keyDown(endTurn(), other); keyUp(endTurn(), other); }
    later(20);
    commit(board(0, 1));
    await settle();
    later(400);
    expect(off(endTurn())).toBe(false);
    expect(keyDown(endTurn(), " ", true)).toBe(false);
    expect(keyUp(endTurn(), " ")).toBe(false);
    expect(sent()).not.toContain("SetAutoPass");
    // A fresh press counts, once, and the page's Space does not pass behind it.
    keyDown(endTurn(), " ");
    keyUp(endTurn(), " ");
    expect(sent()).toEqual(["PassPriority", "SetAutoPass"]);
  });

  it("a key whose release never came takes no later press away", () => {
    fireEvent.keyDown(document.body, { key: "Tab", code: "Tab" });
    commit(board(0, 1));
    later(1000);
    const all = screen.getByRole("button", { name: "Resolve all" });
    all.focus();
    // Its button may be gone by the time Enter is let go, and the panel never hears of it.
    keyDown(all, "Enter");
    expect(dispatchResolveAll).toHaveBeenCalledTimes(1);
    endTurn().focus();
    keyDown(endTurn(), " ");
    keyUp(endTurn(), " ");
    expect(sent()).toEqual(["SetAutoPass"]);
  });

  it("a key the page took leaves no time behind: a click made without a key passes the next window", () => {
    main().focus();
    fireEvent.keyDown(main(), { key: "Enter", code: "Enter" });
    fireEvent.keyUp(main(), { key: "Enter", code: "Enter" });
    later(0);
    commit(board(0, 1));
    later(400);
    fireEvent.click(main(), { detail: 0 });
    expect(passes()).toBe(1);
  });

  it("a click that a blocked page hands over seconds late counts from when it was made", () => {
    later(3000);
    const made = performance.now() - 2000;
    commit(board(0, 1));
    const late = new MouseEvent("pointerdown", { bubbles: true });
    Object.defineProperty(late, "timeStamp", { value: made });
    act(() => { main().dispatchEvent(late); });
    up();
    expect(passes()).toBe(0);
  });

  it.each([0.75, 1.5, 100])("drops delayed global Space made before the label midpoint (handled at %s of the fade)", (handledAt) => {
    const speed = usePreferencesStore.getState().animationSpeedMultiplier;
    const pace = useAnimationStore.getState().pace;
    const fades = new WeakMap<Element, Animation>();
    const animate = vi.spyOn(Element.prototype, "animate").mockImplementation(function (
      this: Element, frames, options,
    ) {
      const startTime = performance.now();
      const duration = Number(typeof options === "number" ? options : options?.duration);
      const animation = {
        startTime,
        get playState() { return performance.now() - startTime < duration ? "running" : "finished"; },
        effect: {
          getComputedTiming: () => ({ duration, progress: (performance.now() - startTime) / duration }),
          getKeyframes: () => frames,
        },
        cancel: vi.fn(),
        finished: new Promise<Animation>(() => {}),
      } as unknown as Animation;
      if (this.matches("[data-corner-label]") && Array.isArray(frames) && frames.some((frame) => frame.opacity !== undefined)) {
        fades.set(this, animation);
        Object.assign(this, { getAnimations: () => animation.playState === "running" ? [animation] : [] });
      }
      return animation;
    });
    try {
      act(() => {
        usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
        useAnimationStore.setState({ pace: null });
      });
      commit(board(0, 1));
      expect(main()).toHaveTextContent(/^Resolve$/);
      const label = main().querySelector("[data-corner-label]")!;
      const fade = fades.get(label)!;
      const duration = Number(fade.effect!.getComputedTiming().duration);
      const late = new KeyboardEvent("keydown", { key: " ", code: "Space", bubbles: true, cancelable: true });
      Object.defineProperty(late, "timeStamp", { value: Number(fade.startTime) + duration / 4 });
      later(Math.ceil(duration * handledAt));
      fireEvent(document.body, late);
      fireEvent.keyUp(document.body, { key: " ", code: "Space" });
      expect(sent()).toEqual([]);

      space();
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });
    } finally {
      animate.mockRestore();
      act(() => {
        usePreferencesStore.setState({ animationSpeedMultiplier: speed });
        useAnimationStore.setState({ pace });
      });
    }
  });

  it("while a pass is on its way nothing passes, however often it is pressed", () => {
    press();
    for (let n = 0; n < 5; n++) { later(200); for (const [, pass] of ways) pass(); }
    expect(passes()).toBe(1);
  });

  it("passes again after undo while the abandoned pass is still on its way", async () => {
    press();
    expect(passes()).toBe(1);
    const abandoned = answer;
    const restored = board(0, 1);
    later(25);
    act(() => useGameStore.setState((s) => ({
      gameState: restored, waitingFor: restored.waiting_for, rewindCount: s.rewindCount + 1, lastCommittedSeq: ++seq,
    })));
    // Still the second half of a double press, undo or not.
    press();
    expect(passes()).toBe(1);
    later(DOUBLE_PRESS_MS);
    press();
    expect(passes()).toBe(2);

    await act(async () => { abandoned(); });
    expect(off()).toBe(true);
    later(DOUBLE_PRESS_MS);
    press();
    expect(passes()).toBe(2);
    await settle();
    press();
    expect(passes()).toBe(3);
  });

  it("keeps a press that is under way when a takeback is confirmed on the board it is on", () => {
    down();
    later(20);
    act(() => useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 })));
    up();
    expect(passes()).toBe(1);
  });

  function mountPassAll(priorityPassingMode: "SkipLowUseWindows" | "FullControl" = "SkipLowUseWindows") {
    const submission = {
      interactionId: "pass-turn.0.1" as InteractionId,
      response: { type: "choose", data: { choiceId: "pass-turn.0.1.pass_turn" as InteractionChoiceId } },
    } as const;
    const state = board(0, 1);
    vi.mocked(dispatchPassTurnInteraction).mockReset().mockResolvedValue(undefined);
    act(() => usePreferencesStore.setState({ priorityPassingMode }));
    commit({
      ...state,
      active_player: 1,
      turn_decision_controller: 1,
      derived: {
        ...state.derived, ...buildPassOffer({ type: "Resolve" }),
        turn: { owner: { type: "Individual", data: 1 } },
        pass_turn_submission: submission,
      },
    });
    later(400);
    const button = screen.getByRole("button", { name: "Pass All" });
    expect(off(button)).toBe(false);
    return { button, submission };
  }

  it("keeps a held Pass All press when a late takeback notice keeps the same window", async () => {
    const { button, submission } = mountPassAll();
    fireEvent.pointerDown(button);
    later(20);
    act(() => useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 })));
    await act(async () => { fireEvent.click(button, { detail: 1 }); });
    expect(dispatchPassTurnInteraction).toHaveBeenCalledExactlyOnceWith(submission, 0);
  });

  it.each(["SkipLowUseWindows", "FullControl"] as const)("keeps a held Pass All press through a brief lock on the same offer in %s", async (priorityMode) => {
    const { button, submission } = mountPassAll(priorityMode);
    fireEvent.keyDown(document.body, { key: "Tab", code: "Tab" });
    button.focus();
    expect(keyDown(button, " ")).toBe(true);
    later(20);
    act(() => useMultiplayerStore.setState({ actionPending: true }));
    expect(off(button)).toBe(true);
    later(20);
    act(() => useMultiplayerStore.setState({ actionPending: false }));
    expect(off(button)).toBe(false);

    await act(async () => { keyUp(button, " "); });
    if (priorityMode === "SkipLowUseWindows") {
      expect(dispatchPassTurnInteraction).toHaveBeenCalledExactlyOnceWith(submission, 0);
      expect(sent()).toEqual([]);
    } else {
      expect(dispatchPassTurnInteraction).not.toHaveBeenCalled();
      expect(sent()).toEqual(["SetAutoPass"]);
    }
  });

  it.each([
    { input: "mouse", label: "Pass All" },
    { input: "touch", label: "Pass All" },
    { input: "Space", label: "Pass All" },
    { input: "mouse", label: "End turn" },
    { input: "Space", label: "End turn" },
    { input: "touch", label: "Pass Priority" },
    { input: "Space", label: "Resolve" },
  ])("drops a held $input press on $label when the turn changes under the same label", ({ input, label }) => {
    const opponentTurn = label === "Pass All" || label === "Pass Priority";
    const activePlayer = opponentTurn ? 1 : 0;
    const state = board(0, label === "Resolve" ? 1 : 0);
    const first: GameState = {
      ...state,
      active_player: activePlayer,
      turn_decision_controller: activePlayer,
      derived: {
        ...state.derived, ...buildPassOffer(label === "Resolve" ? { type: "Resolve" } : undefined),
        turn: { owner: { type: "Individual", data: activePlayer } },
      },
    };
    commit(first);
    later(400);
    const button = screen.getByRole<HTMLButtonElement>("button", { name: label });
    expect(off(button)).toBe(false);

    if (input === "Space") {
      fireEvent.keyDown(document.body, { key: "Tab", code: "Tab" });
      button.focus();
    }
    const begin = () => input === "Space"
      ? keyDown(button, " ")
      : fireEvent.pointerDown(button, { pointerType: input, clientX: 0, clientY: 0 });
    const release = () => input === "Space" ? keyUp(button, " ") : fireEvent.click(button, { detail: 1 });

    expect(begin()).toBe(true);
    later(20);
    // Reuse the offer to exercise turn identity independently of the submission's ID.
    commit({ ...first, turn_number: first.turn_number + 1 });
    expect(screen.getByRole("button", { name: label })).toBe(button);
    release();
    expect(sent()).toEqual([]);

    expect(begin()).toBe(true);
    release();
    expect(sent()).toEqual([label === "Pass All" || label === "End turn" ? "SetAutoPass" : "PassPriority"]);
  });

  it("drops a raw End turn press across a new decision on the same turn", () => {
    const state = board(0);
    const button = endTurn();
    fireEvent.pointerDown(button);
    later(20);
    commit({ ...state, phase: "PostCombatMain" });
    fireEvent.click(button, { detail: 1 });
    expect(sent()).toEqual([]);
    fireEvent.pointerDown(button);
    fireEvent.click(button, { detail: 1 });
    expect(sent()).toEqual(["SetAutoPass"]);
  });

  it("drops a held Pass All when the local player changes on the same turn", () => {
    const { button } = mountPassAll("FullControl");
    act(() => useGameStore.setState({ gameMode: "online" }));
    later(20);
    fireEvent.pointerDown(button);
    later(20);
    const waitingFor = buildPriorityWaitingFor({ data: { player: 2 } });
    const state = useGameStore.getState().gameState!;
    act(() => {
      useGameStore.setState({ gameState: { ...state, waiting_for: waitingFor, priority_player: 2 }, waitingFor });
      useMultiplayerStore.setState({ activePlayerId: 2 });
    });
    expect(screen.getByRole("button", { name: "Pass All" })).toBe(button);
    fireEvent.click(button, { detail: 1 });
    expect(sent()).toEqual([]);
    fireEvent.pointerDown(button);
    fireEvent.click(button, { detail: 1 });
    expect(sent()).toEqual(["SetAutoPass"]);
  });

  it("counts one focused Enter per press across successive turns", () => {
    const state = board(0);
    const button = endTurn();
    fireEvent.keyDown(document.body, { key: "Tab", code: "Tab" });
    button.focus();
    expect(keyDown(button, "Enter")).toBe(true);
    later(20);
    commit({ ...state, turn_number: state.turn_number + 1 });
    expect(keyDown(button, "Enter", true)).toBe(false);
    expect(sent()).toEqual(["SetAutoPass"]);
    keyUp(button, "Enter");
    expect(keyDown(button, "Enter")).toBe(true);
    expect(sent()).toEqual(["SetAutoPass", "SetAutoPass"]);
  });

  it.each([
    { from: "SkipLowUseWindows", to: "FullControl", change: "Fewer stops changes to Full Control" },
    { from: "FullControl", to: "SkipLowUseWindows", change: "Full Control changes to Fewer stops" },
    { from: "FullControl", to: "FullControl", change: "Full Control is restored after Fewer stops" },
  ] as const)("drops held Pass All Space when $change", async ({ from, to }) => {
    const { button, submission } = mountPassAll(from);
    fireEvent.keyDown(document.body, { key: "Tab", code: "Tab" });
    button.focus();
    expect(keyDown(button, " ")).toBe(true);
    later(20);
    if (from === "SkipLowUseWindows") {
      fireEvent.keyDown(button, { key: "f", code: "KeyF" });
    } else {
      act(() => usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" }));
      if (to === from) {
        later(20);
        fireEvent.keyDown(button, { key: "f", code: "KeyF" });
      }
    }
    expect(usePreferencesStore.getState().priorityPassingMode).toBe(to);
    expect(screen.getByRole("button", { name: "Pass All" })).toBe(button);
    await act(async () => { keyUp(button, " "); });
    expect(sent()).toEqual([]);
    expect(dispatchPassTurnInteraction).not.toHaveBeenCalled();

    await act(async () => { keyDown(button, " "); keyUp(button, " "); });
    if (to === "SkipLowUseWindows") {
      expect(dispatchPassTurnInteraction).toHaveBeenCalledExactlyOnceWith(submission, 0);
      expect(sent()).toEqual([]);
    } else {
      expect(sent()).toEqual(["SetAutoPass"]);
      expect(dispatchPassTurnInteraction).not.toHaveBeenCalled();
    }
  });

  it("keeps a press across board updates with the same legacy pass interaction", async () => {
    const { viewerInteraction } = passTurnEnvelopes.heldOwnSeat;
    act(() => useGameStore.setState({ viewerInteraction }));
    down();
    later(20);
    act(() => useGameStore.setState({ lastCommittedSeq: ++seq }));
    up();
    expect(passes()).toBe(1);

    await settle();
    later(DOUBLE_PRESS_MS);
    down();
    later(20);
    act(() => useGameStore.setState({
      viewerInteraction: recommendedPassView("pass"),
    }));
    up();
    expect(passes()).toBe(1);
  });

  it("a held Space passes once and counts again after it was let go", async () => {
    space();
    for (let n = 0; n < 10; n++) { commit(board(0, n)); await settle(); later(100); space(true); }
    expect(passes()).toBe(1);
    fireEvent.keyUp(document.body, { key: " ", code: "Space" });
    space();
    expect(passes()).toBe(2);
  });
});

describe("a pass and the attack that follows it", () => {
  const declared = () => vi.mocked(dispatchAction).mock.calls.filter(([action]) => action.type === "DeclareAttackers").length;

  it("quick clicks after a pass neither arm the attack buttons nor stop a later click", async () => {
    press();
    commit(attack());
    await settle();
    later(120);
    press(2);
    later(100);
    press(3);
    expect(main()).toHaveTextContent("Attack with None");
    // The hand comes to rest: from here every click counts as always.
    later(600);
    press();
    expect(main()).toHaveTextContent("Tap Again");
    later(600);
    press();
    expect([passes(), declared()]).toEqual([1, 1]);
  });

  it("a wait in the middle of a fast run neither confirms, nor takes the confirming click away", () => {
    commit(attack());
    later(300);
    press();
    expect(main()).toHaveTextContent("Tap Again");
    // The one click a confirmation drops.
    press(2);
    // Online, another command is on its way: the button waits, first as it was, then switched off.
    act(() => useMultiplayerStore.setState({ actionPending: true }));
    press(3);
    later(300);
    expect([off(), dim()]).toEqual([true, true]);
    press(4);
    expect(declared()).toBe(0);
    act(() => useMultiplayerStore.setState({ actionPending: false }));
    expect(main()).toHaveTextContent("Tap Again");
    expect(off()).toBe(false);
    press(5);
    expect(declared()).toBe(1);
  });
});

describe("one press makes one visible change", () => {
  it("keeps the button's words while the others answer, dimmed after a moment, and only then says Waiting", async () => {
    press();
    commit(board(1));
    await settle();
    expect(main()).toHaveTextContent("Go to Combat");
    expect([off(), dim()]).toEqual([true, false]);
    later(260);
    expect(main()).toHaveTextContent("Go to Combat");
    expect([off(), dim()]).toEqual([true, true]);
    // The next player's window is no new wait.
    commit(board(2));
    later(700);
    expect(main()).toHaveTextContent("Go to Combat");
    later(100);
    expect(main()).toHaveTextContent("Waiting");
    commit(board(0, 1));
    expect(main()).toHaveTextContent("Resolve");
    expect(off()).toBe(false);
  });

  it("stays switched off for as long as the player's own pass plays out, and counts the wait for others from its end", async () => {
    press();
    later(6000);
    expect(main()).toHaveTextContent("Go to Combat");
    expect(off()).toBe(true);
    press();
    expect(passes()).toBe(1);
    commit(board(1));
    await settle();
    later(900);
    expect(main()).toHaveTextContent("Go to Combat");
    later(100);
    expect(main()).toHaveTextContent("Waiting");
  });

  it("keeps the focus on the button that was pressed by keyboard", async () => {
    main().focus();
    press(0);
    later(300);
    expect(off()).toBe(true);
    expect(document.activeElement).toBe(main());
    // Its next Enter does nothing yet, and is not the page's End turn.
    press(0);
    expect(sent()).toEqual(["PassPriority"]);
    // Nor once it says Waiting: at no time is it `disabled`, which would drop the focus.
    commit(board(1));
    await settle();
    later(2500);
    expect(main()).toHaveTextContent("Waiting");
    expect(main().disabled).toBe(false);
    press(0);
    expect(sent()).toEqual(["PassPriority"]);
    commit(board(0, 1));
    await settle();
    expect(document.activeElement).toBe(main());
  });

  it("does not light up for a window the game passes by itself, but does at once for Full Control", () => {
    commit(board(1));
    later(300);
    setAutomaticPass(true);
    commit(board(0), true);
    expect(off()).toBe(true);
    space();
    press();
    expect(passes()).toBe(0);
    // However long the game takes over it, and nobody is waited for.
    later(5000);
    expect(main()).toHaveTextContent("Go to Combat");
    expect(off()).toBe(true);
    press();
    expect(passes()).toBe(0);
    // The game loop then publishes that nothing passes by itself; the test above runs the real one.
    act(() => { usePreferencesStore.setState({ priorityPassingMode: "FullControl" }); setAutomaticPass(false); });
    expect(off()).toBe(false);
    later(10);
    press();
    expect(passes()).toBe(1);
  });

  it("does not blink when a window that passes itself is over at once", async () => {
    press();
    act(() => setAutomaticPass(true));
    commit(board(0, 1), true);
    await settle();
    later(100);
    // It looks as it did, and takes nothing.
    expect(main()).toHaveTextContent("Go to Combat");
    expect([off(), dim()]).toEqual([true, false]);
    press();
    expect(passes()).toBe(1);
    later(160);
    expect(dim()).toBe(true);
    act(() => setAutomaticPass(false));
    commit(board(0, 2));
    expect(off()).toBe(false);
    expect(main()).toHaveTextContent("Resolve");
  });

  it("gives the player a window the game gave up passing by itself", () => {
    commit(board(1));
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    later(300);
    expect(off()).toBe(true);
    act(() => setAutomaticPass(false));
    expect(off()).toBe(false);
    later(10);
    press();
    expect(passes()).toBe(1);
  });

  it.each([["at once", 0], ["after the wait shows", 2500]])("End turn acts in a window the game passes by itself, %s", (_, wait) => {
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    later(300 + wait);
    expect(off()).toBe(true);
    const turn = document.querySelector<HTMLButtonElement>('[data-corner-slot="turn"]')!;
    expect(off(turn)).toBe(false);
    fireEvent.pointerDown(turn, { clientX: 0, clientY: 0 });
    fireEvent.click(turn, { detail: 1 });
    expect(sent()).toHaveLength(1);
    expect(sent()).not.toContain("PassPriority");
  });

  it("offers Resolve All, which the last window had no use for, in a window the game passes by itself", () => {
    commit(board(1));
    act(() => setAutomaticPass(true));
    commit(board(0, 1), true);
    later(300);
    expect(main()).toHaveTextContent("Go to Combat");
    expect(off()).toBe(true);
    expect(off(screen.getByRole("button", { name: "Resolve all" }))).toBe(false);
  });

  it("takes Stop passing away once there is nothing left to stop", () => {
    const passing: GameState = { ...board(1), auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } };
    commit(passing);
    later(3000);
    expect(screen.getByRole("button", { name: "Stop passing" })).toBeEnabled();
    commit(board(1));
    const stop = screen.getByRole("button", { name: "Stop passing" });
    expect([off(stop), dim(stop)]).toEqual([true, false]);
    fireEvent.click(screen.getByRole("button", { name: "Stop passing" }), { detail: 0 });
    expect(sent()).toEqual([]);
    later(260);
    expect(screen.queryByRole("button", { name: "Stop passing" })).toBeNull();
    expect(main()).toHaveTextContent("Waiting");
  });

  it("keeps both stop buttons lit and pressable during an online send", () => {
    const click = (button: HTMLElement) => {
      fireEvent.pointerDown(button, { clientX: 0, clientY: 0 });
      fireEvent.click(button, { detail: 1 });
    };
    const pending = (actionPending: boolean) => act(() => useMultiplayerStore.setState({ actionPending }));
    commit(board(0, 1));
    act(() => useGameStore.setState({ gameMode: "online" }));
    pending(true);
    const end = screen.getByRole("button", { name: "End turn" });
    const all = screen.getByRole("button", { name: "Resolve all" });
    expect([off(end), off(all)]).toEqual([true, true]);
    click(end);
    click(all);
    expect(sent()).toEqual([]);
    expect(dispatchResolveAll).not.toHaveBeenCalled();

    pending(false);
    const env = passTurnEnvelopes.heldOwnSeat;
    const held = { ...board(0, 1), auto_pass: envelopeAutoPass(env) };
    act(() => useGameStore.setState({
      gameState: held, waitingFor: held.waiting_for, viewerInteraction: env.viewerInteraction,
    }));
    pending(true);
    later(300);
    const stop = screen.getByRole("button", { name: "Stop passing" });
    expect(stop.closest("[data-action-button-panel]")).toHaveAttribute("data-corner-held");
    expect(off(stop)).toBe(false);
    expect(stop.dataset.cornerFace).toMatch(/^stop /);
    click(stop);
    expect(sent()).toEqual(["CancelAutoPass"]);

    pending(false);
    commit({ ...board(1, 2), auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 2 } } });
    act(() => useGameStore.setState({ gameMode: "online" }));
    pending(true);
    later(300);
    const cancel = screen.getByRole("button", { name: "Resolving Stack..." });
    expect(cancel.closest("[data-action-button-panel]")).toHaveAttribute("data-corner-held");
    expect(off(cancel)).toBe(false);
    expect(cancel.dataset.cornerFace).toMatch(/^stop /);
    click(cancel);
    expect(sent()).toEqual(["CancelAutoPass", "CancelAutoPass"]);
  });

  it.each(["Stop passing", "Resolving Stack..."])("consumes a reported refusal from %s", (label) => {
    const env = passTurnEnvelopes.heldOwnSeat;
    if (label === "Stop passing") {
      const held = { ...board(0, 1), auto_pass: envelopeAutoPass(env) };
      act(() => useGameStore.setState({
        gameState: held, waitingFor: held.waiting_for, viewerInteraction: env.viewerInteraction,
      }));
    } else {
      commit({ ...board(1, 2), auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 2 } } });
    }
    act(() => useGameStore.setState({ gameMode: "online" }));
    later(300);
    const rejected = Promise.reject<void>(new Error("Stop refused"));
    // Keep the failure local to this test when the click forgets to catch it.
    void rejected.catch(() => undefined);
    const catchRefusal = vi.spyOn(rejected, "catch");
    vi.mocked(dispatchAction).mockReturnValueOnce(rejected);
    const stop = screen.getByRole("button", { name: label });
    fireEvent.pointerDown(stop, { clientX: 0, clientY: 0 });
    fireEvent.click(stop, { detail: 1 });
    expect(sent()).toEqual(["CancelAutoPass"]);
    expect(catchRefusal).toHaveBeenCalled();
  });

  it("stopping works while the buttons are held", () => {
    const run = (holder: number, stack: number): GameState => ({ ...board(holder, stack), auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 2 } } });
    commit(run(1, 2));
    // The run passes the player's own window by itself: nothing lights up, and it can still be stopped.
    act(() => setAutomaticPass(true));
    commit(run(0, 1), true);
    const stop = screen.getByRole("button", { name: "Resolving Stack..." });
    expect(stop).toBeEnabled();
    fireEvent.pointerDown(stop, { clientX: 0, clientY: 0 });
    fireEvent.click(stop, { detail: 1 });
    expect(vi.mocked(dispatchAction).mock.calls.map(([action]) => action.type)).toContain("CancelAutoPass");
  });
});

it("an idle first board starts with none of the previous game's settled rows", () => {
  commit(board(0, 1));
  expect(screen.getByRole("button", { name: "Resolve all" })).toBeInTheDocument();
  const panel = main().closest("[data-action-button-panel]");
  commit(board(1, 1));
  const idle = board(1);
  act(() => useGameStore.setState((s) => ({
    gameState: idle, waitingFor: idle.waiting_for, gameSessionGeneration: s.gameSessionGeneration + 1, lastCommittedSeq: ++seq,
  })));

  expect(main().closest("[data-action-button-panel]")).toBe(panel);
  expect(main()).toHaveTextContent("Waiting");
  expect(screen.queryByRole("button", { name: "Resolve all" })).toBeNull();
});

describe("a button that stops acting keeps its look for a moment", () => {
  const turn = () => document.querySelector<HTMLButtonElement>('[data-corner-slot="turn"]')!;
  const all = () => screen.getByRole<HTMLButtonElement>("button", { name: "Resolve all" });

  it.each(ways)("takes nothing at once, looks the same at 249ms and dimmed after it (%s)", (_, pass) => {
    const lit = look();
    pass();
    expect(main()).toHaveAttribute("aria-disabled", "true");
    expect(main().disabled).toBe(false);
    expect(look()).toEqual(lit);
    later(249);
    expect(look()).toEqual(lit);
    later(1);
    expect(dim()).toBe(true);
    expect(main().dataset.cornerFace).toMatch(/^dim /);
    expect(main()).toHaveTextContent("Go to Combat");
  });

  it("treats the buttons beside it alike", async () => {
    commit(board(0, 1));
    later(1000);
    const lit = [look(), look(turn()), look(all())];
    press();
    // Off from the press itself, while the window on screen is still the one that was passed.
    expect([off(), off(turn()), off(all())]).toEqual([true, true, true]);
    expect([look(), look(turn()), look(all())]).toEqual(lit);
    commit(board(1, 1));
    await settle();
    expect([off(), off(turn()), off(all())]).toEqual([true, true, true]);
    later(249);
    expect([look(), look(turn()), look(all())]).toEqual(lit);
    later(1);
    expect([dim(), dim(turn()), dim(all())]).toEqual([true, true, true]);
  });

  it.each([0, 100, 240])("stays as it was when the next decision is there after %sms", async (wait) => {
    commit(board(0, 2));
    later(1000);
    const lit = [look(), look(turn()), look(all())];
    press();
    commit(board(1, 2));
    await settle();
    later(wait);
    expect([look(), look(turn()), look(all())]).toEqual(lit);
    commit(board(0, 1));
    expect([off(), off(turn()), off(all())]).toEqual([false, false, false]);
    expect([look(), look(turn()), look(all())]).toEqual(lit);
    later(1000);
    expect([look(), look(turn()), look(all())]).toEqual(lit);
  });

  it("dims 250ms after the press, once, across a window that passes itself", async () => {
    press();
    later(100);
    act(() => setAutomaticPass(true));
    commit(board(0, 1), true);
    await settle();
    later(100);
    // The game loop says so as the next window arrives.
    commit(board(1));
    act(() => setAutomaticPass(false));
    expect(dim()).toBe(false);
    later(49);
    expect(dim()).toBe(false);
    later(1);
    expect(dim()).toBe(true);
    // A second such window between two waits does not light it again.
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    expect(dim()).toBe(true);
    commit(board(2));
    act(() => setAutomaticPass(false));
    expect(dim()).toBe(true);
  });

  it("keeps the look for the same time online, while the command is on its way", () => {
    const lit = [look(), look(turn())];
    act(() => useMultiplayerStore.setState({ actionPending: true }));
    expect([off(), off(turn())]).toEqual([true, true]);
    later(249);
    expect([look(), look(turn())]).toEqual(lit);
    later(1);
    expect([dim(), dim(turn())]).toEqual([true, true]);
  });

  it.each([["game speed 0", 0], ["reduced motion", 1]])("still changes after 250ms at %s", (_, speed) => {
    const before = usePreferencesStore.getState().animationSpeedMultiplier;
    const matchMedia = window.matchMedia;
    if (speed) {
      window.matchMedia = (query: string): MediaQueryList => Object.assign(new EventTarget(), {
        matches: query.includes("reduce"), media: query, onchange: null,
        addListener: () => {}, removeListener: () => {},
      });
    }
    try {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: speed }));
      press();
      later(249);
      expect([off(), dim()]).toEqual([true, false]);
      later(1);
      expect(dim()).toBe(true);
    } finally {
      window.matchMedia = matchMedia;
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: before }));
    }
  });
});

describe("the tooltip goes with the lit look", () => {
  const button = (slot: string) => document.querySelector<HTMLButtonElement>(`[data-corner-slot="${slot}"]`)!;
  const hover = (slot: string) => act(() => {
    const move = new Event("pointermove");
    Object.assign(move, { pointerType: "mouse" });
    button(slot).dispatchEvent(move);
  });
  const tips = () => Array.from(document.querySelectorAll<HTMLElement>('[role="tooltip"]'), (tip) => tip.textContent);
  const shown = () => Array.from(document.querySelectorAll<HTMLElement>('[role="tooltip"]')).filter((tip) => tip.style.visibility === "visible");

  it("stays through the 250ms, closes as the button dims, and opens again only when pointed at", async () => {
    hover("main");
    expect(shown()).toHaveLength(1);
    press();
    commit(board(1));
    await settle();
    later(249);
    expect(shown()).toHaveLength(1);
    later(1);
    expect(tips().filter((tip) => tip?.includes("Pass priority"))).toEqual([]);
    expect(main()).not.toHaveAttribute("aria-describedby");
    later(1000);
    hover("main");
    expect(shown()).toHaveLength(0);
    later(2000);
    expect(main()).toHaveTextContent("Waiting");
    expect(tips()).toEqual([]);
    commit(board(0, 1));
    // The pointer has not moved since: nothing opens by itself.
    expect(shown()).toHaveLength(0);
    hover("main");
    expect(shown()).toHaveLength(1);
  });

  it("closes the tooltips of the buttons beside it too", async () => {
    commit(board(0, 1));
    hover("turn");
    hover("all");
    expect(shown()).toHaveLength(2);
    press();
    commit(board(1, 1));
    await settle();
    later(249);
    expect(shown()).toHaveLength(2);
    later(1);
    expect(shown()).toHaveLength(0);
  });

  it("closes in a window the game passes by itself once the button dims", () => {
    hover("main");
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    later(250);
    expect(shown()).toHaveLength(0);
  });
});

describe("no second press before the button has dimmed", () => {
  /** A second press on the button by each way there is. */
  const again: [string, () => void][] = [
    ["click", () => press()],
    ["Space", () => { space(); fireEvent.keyUp(document.body, { key: " ", code: "Space" }); }],
    ["Enter on the focused button", () => {
      fireEvent.keyDown(document.body, { key: "Tab", code: "Tab" });
      main().focus();
      fireEvent.keyDown(main(), { key: "Enter", code: "Enter" });
      fireEvent.click(main(), { detail: 0 });
      fireEvent.keyUp(main(), { key: "Enter", code: "Enter" });
    }],
  ];

  it.each(again)("%s, 100ms and 249ms after the press, sends nothing", async (_, second) => {
    press();
    commit(board(1));
    await settle();
    later(100);
    second();
    later(149);
    expect(dim()).toBe(false);
    second();
    expect(sent()).toEqual(["PassPriority"]);
  });

  it.each(again)("%s while the pass is still on its way sends nothing", (_, second) => {
    press();
    later(249);
    second();
    expect(sent()).toEqual(["PassPriority"]);
  });
});

describe("Waiting comes in the end", () => {
  it("counts the wait for others across a window the game passes by itself", async () => {
    press();
    commit(board(1));
    await settle();
    later(500);
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    later(100);
    commit(board(2));
    act(() => setAutomaticPass(false));
    later(399);
    expect(main()).toHaveTextContent("Go to Combat");
    later(1);
    expect(main()).toHaveTextContent("Waiting");
    // Said once, it stays said over the next such window.
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    expect(main()).toHaveTextContent("Waiting");
    commit(board(1));
    act(() => setAutomaticPass(false));
    expect(main()).toHaveTextContent("Waiting");
  });

  it("counts on while the game's own pass of such a window is on its way online", async () => {
    press();
    commit(board(1));
    await settle();
    later(500);
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    act(() => useMultiplayerStore.setState({ actionPending: true }));
    later(100);
    // The answer may be drawn before the command is reported as done.
    commit(board(2));
    act(() => setAutomaticPass(false));
    later(50);
    act(() => useMultiplayerStore.setState({ actionPending: false }));
    later(349);
    expect(main()).toHaveTextContent("Go to Combat");
    later(1);
    expect(main()).toHaveTextContent("Waiting");
  });

  it("starts the wait again after a command of the player's own", async () => {
    press();
    commit(board(1));
    await settle();
    later(500);
    act(() => useMultiplayerStore.setState({ actionPending: true }));
    later(100);
    act(() => useMultiplayerStore.setState({ actionPending: false }));
    later(900);
    expect(main()).not.toHaveTextContent("Waiting");
    later(100);
    expect(main()).toHaveTextContent("Waiting");
  });

  it("starts the wait again after a window that is the player's to decide", async () => {
    press();
    commit(board(1));
    await settle();
    later(900);
    commit(board(0));
    commit(board(1));
    later(900);
    expect(main()).not.toHaveTextContent("Waiting");
  });
});

describe("after a pass press only what stops something acts", () => {
  const slot = (name: string) => document.querySelector<HTMLButtonElement>(`[data-corner-slot="${name}"]`)!;
  const enter = () => {
    fireEvent.keyDown(document.body, { key: "Enter", code: "Enter" });
    fireEvent.keyUp(document.body, { key: "Enter", code: "Enter" });
  };
  const click = (button: HTMLElement) => {
    fireEvent.pointerDown(button, { clientX: 0, clientY: 0 });
    fireEvent.click(button, { detail: 1 });
  };

  it("End turn, Resolve all and an offer take nothing while the pass plays out", () => {
    commit(board(0, 1));
    act(() => useGameStore.setState({ legalActions: [{ type: "CompanionToHand" }] }));
    later(1000);
    const offer = () => slot("offer-companion");
    const lit = [look(slot("turn")), look(slot("all")), look(offer())];
    press();
    for (const button of [slot("turn"), slot("all"), offer()]) click(button);
    expect(sent()).toEqual(["PassPriority"]);
    expect([off(slot("turn")), off(slot("all")), off(offer())]).toEqual([true, true, true]);
    later(249);
    expect([look(slot("turn")), look(slot("all")), look(offer())]).toEqual(lit);
    later(1);
    expect([dim(), dim(slot("turn")), dim(slot("all")), dim(offer())]).toEqual([true, true, true, true]);
  });

  it("stays so over a window the game passes by itself, until the player decides again", async () => {
    press();
    act(() => setAutomaticPass(true));
    commit(board(0, 1), true);
    await settle();
    expect([off(slot("turn")), off(slot("all"))]).toEqual([true, true]);
    later(250);
    expect([dim(), dim(slot("turn")), dim(slot("all"))]).toEqual([true, true, true]);
    click(slot("turn"));
    enter();
    expect(sent()).toEqual(["PassPriority"]);
    act(() => setAutomaticPass(false));
    commit(board(0, 1));
    expect([off(), off(slot("turn")), off(slot("all"))]).toEqual([false, false, false]);
  });

  it("Enter does nothing from the press to the next decision, then ends the turn again", async () => {
    press();
    enter();
    commit(board(1));
    await settle();
    later(1000);
    enter();
    later(2000);
    enter();
    expect(sent()).toEqual(["PassPriority"]);
    commit(board(0));
    enter();
    expect(sent()).toEqual(["PassPriority", "SetAutoPass"]);
  });

  it.each([["a click", () => press()], ["Space", () => space()]])("%s, then Enter at once, passes once and does not end the turn", (_, pass) => {
    pass();
    enter();
    expect(sent()).toEqual(["PassPriority"]);
  });

  it("Enter does nothing while End turn is off because somebody else decides, and ends the turn once it is lit", () => {
    commit(board(1));
    later(3000);
    expect(off(slot("turn"))).toBe(true);
    enter();
    expect(sent()).toEqual([]);
    commit(board(0));
    enter();
    expect(sent()).toEqual(["SetAutoPass"]);
  });

  it("Enter ends the turn in a window the game passes by itself, where End turn still acts", () => {
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    expect(off(slot("turn"))).toBe(false);
    enter();
    expect(sent()).toEqual(["SetAutoPass"]);
  });
});

describe("a window that passes itself with no lit look to keep is never lit", () => {
  it.each([["", false], [" under StrictMode", true]])("after an attack declaration%s", (_, strict) => {
    cleanup();
    render(strict ? <StrictMode><Page /></StrictMode> : <Page />);
    commit(attack());
    later(1000);
    act(() => setAutomaticPass(true));
    commit(board(0), true);
    expect(dim()).toBe(true);
    for (let n = 0; n < 3; n++) {
      later(60);
      // Anything at all draws the panel again.
      act(() => useGameStore.setState({ lastCommittedSeq: ++seq }));
      expect(dim()).toBe(true);
    }
    // Nor after another player's moment in between.
    commit(board(1));
    commit(board(0), true);
    expect(dim()).toBe(true);
  });
});
