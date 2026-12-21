import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { GameEvent, GameState, StackEntry } from "../../../adapter/types.ts";
import { type GameStore, useGameStore } from "../../../stores/gameStore.ts";
import { buildStackEntry, gameStateFactory, recommendedPassView } from "../../../test/factories/gameStateFactory.ts";
import { noteOwnTouch, trackSeatActivations } from "../seatActivation.ts";

function makeSeat(id: string) {
  const seat = document.createElement("div");
  seat.dataset.playSurface = id;
  const content = document.createElement("div");
  const control = document.createElement("button");
  content.appendChild(control);
  seat.appendChild(content);
  document.body.appendChild(seat);
  return { seat, content, control };
}

interface DecisionOptions {
  identity?: string;
  window?: number | null;
  stack?: StackEntry[];
  turn?: number;
  phase?: GameState["phase"];
  viewerInteraction?: GameStore["viewerInteraction"];
  events?: GameEvent[];
}

const DECISION_IDENTITY = "decision";
const TOUCHED_ID = 2;
const TOUCH_TARGET = { object_id: TOUCHED_ID, incarnation: 0 };
const EXISTING = buildStackEntry({ id: 1, source_id: 1 });
const BASE_STACK = [EXISTING];
const TOUCH_TRIGGER = buildStackEntry({ id: 2, source_id: TOUCHED_ID });
const SECOND_TOUCH_TRIGGER = buildStackEntry({ id: 3, source_id: TOUCHED_ID });
const TOUCH_STACK = [EXISTING, TOUCH_TRIGGER];
const OBJECT_TOUCHED: GameEvent = { type: "ObjectTouched", data: { player: 0, object_id: TOUCHED_ID } };
const PRIORITY_PASSED: GameEvent = { type: "PriorityPassed", data: { player_id: 0 } };
const STACK_RESOLVED: GameEvent = { type: "StackResolved", data: { object_id: 1 } };

function decisionState({
  identity = DECISION_IDENTITY,
  window = 0,
  stack = BASE_STACK,
  turn = 1,
  phase = "PreCombatMain",
}: DecisionOptions = {}): GameState {
  const state = gameStateFactory.withPlayers(0, 1).priority(0).onTurn(turn).build();
  const derived: NonNullable<GameState["derived"]> = {
    ...state.derived,
    waiting_for_identity: identity,
  };
  if (window !== null) derived.priority_window_identity = window;
  return { ...state, phase, stack, derived };
}

function installDecision(options: DecisionOptions = {}): void {
  const state = decisionState({ window: 0, stack: BASE_STACK, ...options });
  useGameStore.setState({
    gameState: state,
    waitingFor: state.waiting_for,
    viewerInteraction: options.viewerInteraction ?? null,
    gameSessionGeneration: 1,
    pendingUndoId: null,
    rewindCount: 0,
    events: options.events ?? [OBJECT_TOUCHED],
  });
}

function changeDecision(options: DecisionOptions = {}): void {
  const state = decisionState({ window: 1, stack: TOUCH_STACK, ...options });
  useGameStore.setState({
    gameState: state,
    waitingFor: state.waiting_for,
    viewerInteraction: options.viewerInteraction ?? null,
    events: options.events ?? [OBJECT_TOUCHED],
  });
}

const VIEWER_CAN_SUBMIT = { ...recommendedPassView("priority"), canSubmit: true };
const VIEWER_CANNOT_SUBMIT = { ...recommendedPassView("priority"), canSubmit: false };

function cardSeat(id: string, cardId = String(TOUCHED_ID), incarnation = "0") {
  const seat = document.createElement("div");
  seat.dataset.playSurface = id;
  const content = document.createElement("div");
  const card = document.createElement("div");
  card.dataset.permanentCard = cardId;
  card.dataset.objectIncarnation = incarnation;
  const control = document.createElement("button");
  card.appendChild(control);
  content.appendChild(card);
  seat.appendChild(content);
  document.body.appendChild(seat);
  disposers.push(trackSeatActivations(content).dispose);
  return { content, card, control };
}

function pointer(control: Element, type: "pointerdown" | "pointerup", pointerId: number): boolean {
  const event = new PointerEvent(type, { pointerId, bubbles: true, cancelable: true });
  return control.dispatchEvent(event);
}

function clickControl(control: Element): boolean {
  const click = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
  return control.dispatchEvent(click);
}

const disposers: Array<() => void> = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  document.body.innerHTML = "";
});

describe("seatActivation compatibility-click scoping", () => {
  it("preserves a pending release when another button in that seat is activated by keyboard", () => {
    const { content, control } = makeSeat("a");
    const other = content.appendChild(document.createElement("button"));
    disposers.push(trackSeatActivations(content).dispose);
    for (const type of ["pointerdown", "pointerup"]) control.dispatchEvent(new PointerEvent(type, { pointerId: 11, bubbles: true }));
    const keyboard = other.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 0 }));
    const original = control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
    expect([keyboard, original]).toEqual([true, true]);
  });

  it("rejects a cancelled seat's stale click without consuming another seat's release", () => {
    const a = makeSeat("a");
    const b = makeSeat("b");
    const tracker = trackSeatActivations(a.content);
    disposers.push(tracker.dispose, trackSeatActivations(b.content).dispose);
    a.control.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 12, bubbles: true }));
    tracker.cancel(12);
    a.control.dispatchEvent(new PointerEvent("pointerup", { pointerId: 12, bubbles: true }));
    for (const type of ["pointerdown", "pointerup"]) b.control.dispatchEvent(new PointerEvent(type, { pointerId: 13, bubbles: true }));
    const click = () => new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    const results = [b.control.dispatchEvent(click()), a.control.dispatchEvent(click())];
    for (const pointerId of [12, 13]) window.dispatchEvent(new PointerEvent("pointercancel", { pointerId }));
    expect(results).toEqual([true, false]);
  });

  it("keeps a cancelled release scoped to its own control within the same seat", () => {
    const { content, control } = makeSeat("a");
    const other = content.appendChild(document.createElement("button"));
    const tracker = trackSeatActivations(content);
    disposers.push(tracker.dispose);
    control.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 14, bubbles: true }));
    tracker.cancel(14);
    control.dispatchEvent(new PointerEvent("pointerup", { pointerId: 14, bubbles: true }));
    for (const type of ["pointerdown", "pointerup"]) {
      other.dispatchEvent(new PointerEvent(type, { pointerId: 15, bubbles: true }));
    }
    const click = () => new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    expect([other.dispatchEvent(click()), control.dispatchEvent(click())]).toEqual([true, false]);
  });

  it.each(["pointerup", "pointercancel"])("finishes a rejected press whose %s lands on the picture", (type) => {
    const { content, control } = makeSeat("a");
    const tracker = trackSeatActivations(content);
    disposers.push(tracker.dispose);
    control.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 16, bubbles: true }));
    tracker.cancel(16);
    expect(tracker.finish(new PointerEvent(type, { pointerId: 16 }))).toBe(true);
    if (type === "pointercancel") {
      expect(tracker.finish(new PointerEvent("pointercancel", { pointerId: 16 }))).toBe(false);
      return;
    }
    const click = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    expect(control.dispatchEvent(click)).toBe(false);
  });

  it("matches simultaneous pending releases within the clicked seat", () => {
    const seats = [makeSeat("seat-a"), makeSeat("seat-b")];
    seats.forEach(({ content, control }, index) => {
      const tracker = trackSeatActivations(content);
      disposers.push(() => {
        control.dispatchEvent(new PointerEvent("pointercancel", { bubbles: true, pointerId: index + 1 }));
        tracker.dispose();
      });
      for (const type of ["pointerdown", "pointerup"]) {
        control.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: index + 1, pointerType: "touch" }));
      }
    });
    for (const { control } of seats.reverse()) {
      expect(control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))).toBe(true);
    }
  });

  // Sol review finding 3: a touch release stays "pending" (its compatibility
  // click, which carries no pointerId, may still arrive) for up to a second.
  // A keyboard Enter/Space activation elsewhere fires a plain `click` with no
  // pointerId too, so the old code's `uniqueRelease` match could consume an
  // utterly unrelated seat's keyboard click and preventDefault/reject it.
  it.each([false, true])("keeps the first release through another seat's keyboard click (stale: %s)", (stale) => {
    const a = makeSeat("seat-a");
    const b = makeSeat("seat-b");
    disposers.push(trackSeatActivations(a.content).dispose, trackSeatActivations(b.content).dispose);

    a.control.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerId: 7, pointerType: "touch" }));
    a.control.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, pointerId: 7, pointerType: "touch" }));

    // A synthetic, pointerId-less click on seat B's own control - exactly what
    // a keyboard activation produces.
    const keyboardClick = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 0 });
    b.control.dispatchEvent(keyboardClick);

    expect(keyboardClick.defaultPrevented).toBe(false);

    // Losing the release entirely would also let a stale click through.
    if (stale) a.control.dataset.objectId = "replacement";
    const realCompatClick = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    a.control.dispatchEvent(realCompatClick);
    expect(realCompatClick.defaultPrevented).toBe(stale);
  });
});

describe("seatActivation own touch", () => {
  let original: GameStore | undefined;
  beforeEach(() => {
    original = useGameStore.getState();
  });
  afterEach(() => {
    if (original) useGameStore.setState(original, true);
  });

  it("carries a press across the decision change its own touch caused: lift and click land", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 21)).toBe(true);
    const touch = noteOwnTouch(21, TOUCH_TARGET);
    changeDecision();
    touch(true);
    expect(pointer(control, "pointerup", 21)).toBe(true);
    expect(clickControl(control)).toBe(true);
    expect(clicks).toBe(1);
  });

  it("refuses a press when another change alone replaced its decision", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    pointer(control, "pointerdown", 22);
    changeDecision();
    expect(pointer(control, "pointerup", 22)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it.each(["own first", "other first"] as const)(
    "refuses a press when its own touch and another change both replaced the decision (%s)",
    (order) => {
      installDecision();
      const { control } = cardSeat("a");
      let clicks = 0;
      control.addEventListener("click", () => { clicks += 1; });
      pointer(control, "pointerdown", 23);
      const touch = noteOwnTouch(23, TOUCH_TARGET);
      if (order === "own first") {
        changeDecision();
        changeDecision({ identity: "elsewhere" });
      } else {
        changeDecision({ identity: "elsewhere" });
        changeDecision();
      }
      touch(true);
      expect(pointer(control, "pointerup", 23)).toBe(false);
      expect(clickControl(control)).toBe(false);
      expect(clicks).toBe(0);
    },
  );

  it("refuses a press when another pointer's touch replaced the decision", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    pointer(control, "pointerdown", 24);
    const touch = noteOwnTouch(25, TOUCH_TARGET);
    changeDecision();
    touch(true);
    expect(pointer(control, "pointerup", 24)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("refuses a press when the engine refused its touch and an unrelated change replaced the decision", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    pointer(control, "pointerdown", 26);
    const touch = noteOwnTouch(26, TOUCH_TARGET);
    changeDecision();
    touch(false);
    expect(pointer(control, "pointerup", 26)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it.each(["leaves", "incarnation"] as const)(
    "refuses a press carried by its own touch when the card changes too (%s)",
    (change) => {
      installDecision();
      const { content, card, control } = cardSeat("a");
      let clicks = 0;
      control.addEventListener("click", () => { clicks += 1; });
      pointer(control, "pointerdown", 27);
      const touch = noteOwnTouch(27, TOUCH_TARGET);
      changeDecision();
      if (change === "leaves") {
        card.remove();
        touch(true);
        expect(pointer(content, "pointerup", 27)).toBe(false);
        expect(clickControl(content)).toBe(false);
      } else {
        card.dataset.objectIncarnation = "1";
        touch(true);
        expect(pointer(control, "pointerup", 27)).toBe(false);
        expect(clickControl(control)).toBe(false);
      }
      expect(clicks).toBe(0);
    },
  );

  it("carries a press whose touch was sent before its down and applied after it", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    const touch = noteOwnTouch(28, TOUCH_TARGET);
    expect(pointer(control, "pointerdown", 28)).toBe(true);
    changeDecision();
    touch(true);
    expect(pointer(control, "pointerup", 28)).toBe(true);
    expect(clickControl(control)).toBe(true);
    expect(clicks).toBe(1);
  });

  const refused: Array<[string, DecisionOptions | undefined, DecisionOptions | undefined]> = [
    ["window +2 in one transition", undefined, { window: 2 }],
    ["prompt identity changed", undefined, { identity: "other" }],
    ["phase changed", undefined, { phase: "BeginCombat" }],
    ["turn changed", undefined, { turn: 2 }],
    ["an entry that was on the stack is gone", { stack: [EXISTING, TOUCH_TRIGGER] }, { window: 1, stack: [EXISTING] }],
    ["the window number is missing before", { window: null }, undefined],
    ["the window number is missing after", undefined, { window: null }],
    ["the viewer can no longer submit", { viewerInteraction: VIEWER_CAN_SUBMIT }, { viewerInteraction: VIEWER_CANNOT_SUBMIT }],
  ];
  it.each(refused)("refuses a press when %s", (_name, before, after) => {
    installDecision(before);
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 29)).toBe(true);
    const touch = noteOwnTouch(29, TOUCH_TARGET);
    changeDecision(after);
    touch(true);
    expect(pointer(control, "pointerup", 29)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("carries a press when the touch adds its trigger on top of the existing stack in the next window", () => {
    installDecision({ stack: BASE_STACK });
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 30)).toBe(true);
    const touch = noteOwnTouch(30, TOUCH_TARGET);
    changeDecision({ window: 1, stack: [EXISTING, TOUCH_TRIGGER] });
    touch(true);
    expect(pointer(control, "pointerup", 30)).toBe(true);
    expect(clickControl(control)).toBe(true);
    expect(clicks).toBe(1);
  });

  it("refuses a press when the touch's snapshot also passed priority and resolved the stack", () => {
    installDecision({ stack: BASE_STACK });
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 31)).toBe(true);
    const touch = noteOwnTouch(31, TOUCH_TARGET);
    changeDecision({
      window: 1,
      stack: BASE_STACK,
      events: [OBJECT_TOUCHED, PRIORITY_PASSED, STACK_RESOLVED],
    });
    touch(true);
    expect(pointer(control, "pointerup", 31)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("refuses a press when the touch's snapshot also passed priority", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 32)).toBe(true);
    const touch = noteOwnTouch(32, TOUCH_TARGET);
    changeDecision({ events: [OBJECT_TOUCHED, PRIORITY_PASSED] });
    touch(true);
    expect(pointer(control, "pointerup", 32)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("refuses a press when the stack gained an entry from another source beside the touch's trigger", () => {
    installDecision();
    const otherSource = buildStackEntry({ id: 4, source_id: 3 });
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 33)).toBe(true);
    const touch = noteOwnTouch(33, TOUCH_TARGET);
    changeDecision({ stack: [EXISTING, TOUCH_TRIGGER, otherSource] });
    touch(true);
    expect(pointer(control, "pointerup", 33)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it.each([
    ["no touch event", [] as GameEvent[]],
    ["a touch of another object", [{ type: "ObjectTouched", data: { player: 0, object_id: 3 } } as GameEvent]],
  ])("refuses a press when the snapshot carries %s", (_name, events) => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 34)).toBe(true);
    const touch = noteOwnTouch(34, TOUCH_TARGET);
    changeDecision({ events });
    touch(true);
    expect(pointer(control, "pointerup", 34)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("refuses a press on another card carried by a touch of the pressed pointer's other target", () => {
    installDecision();
    const { control } = cardSeat("a", "1");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 35)).toBe(true);
    const touch = noteOwnTouch(35, TOUCH_TARGET);
    changeDecision();
    touch(true);
    expect(pointer(control, "pointerup", 35)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("refuses a hover's touch applied after a press began on another card", () => {
    installDecision();
    const { control } = cardSeat("a", "1");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    const touch = noteOwnTouch(36, TOUCH_TARGET);
    expect(pointer(control, "pointerdown", 36)).toBe(true);
    changeDecision();
    touch(true);
    expect(pointer(control, "pointerup", 36)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("carries only the first of two clean touches during one press", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 37)).toBe(true);
    const first = noteOwnTouch(37, TOUCH_TARGET);
    changeDecision({ window: 1, stack: TOUCH_STACK });
    first(true);
    const second = noteOwnTouch(37, TOUCH_TARGET);
    changeDecision({ window: 2, stack: [EXISTING, TOUCH_TRIGGER, SECOND_TOUCH_TRIGGER] });
    second(true);
    expect(pointer(control, "pointerup", 37)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("refuses a press when the touch names the same card id at another incarnation", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 38)).toBe(true);
    const touch = noteOwnTouch(38, { object_id: TOUCHED_ID, incarnation: 1 });
    changeDecision();
    touch(true);
    expect(pointer(control, "pointerup", 38)).toBe(false);
    expect(clickControl(control)).toBe(false);
    expect(clicks).toBe(0);
  });

  it("carries a press when the touch puts two triggers of the pressed card on the stack", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 39)).toBe(true);
    const touch = noteOwnTouch(39, TOUCH_TARGET);
    changeDecision({ window: 1, stack: [EXISTING, TOUCH_TRIGGER, SECOND_TOUCH_TRIGGER] });
    touch(true);
    expect(pointer(control, "pointerup", 39)).toBe(true);
    expect(clickControl(control)).toBe(true);
    expect(clicks).toBe(1);
  });
});
