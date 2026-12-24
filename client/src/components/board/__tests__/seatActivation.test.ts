import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { GameEvent, GameState, StackEntry } from "../../../adapter/types.ts";
import { type GameStore, useGameStore } from "../../../stores/gameStore.ts";
import { buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { carryOwnTouch, carryPictures, touchOrigin, trackSeatActivations } from "../seatActivation.ts";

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
  revision?: number | undefined;
  ownTouch?: OwnTouch | null;
}

interface OwnTouch {
  target: { object_id: number; incarnation: number };
  from_revision: number;
}

const DECISION_IDENTITY = "decision";
const TOUCHED_ID = 2;
const TOUCH_TARGET = { object_id: TOUCHED_ID, incarnation: 0 };
const TOUCH_RECEIPT: OwnTouch = { target: TOUCH_TARGET, from_revision: 10 };
const EXISTING = buildStackEntry({ id: 1, source_id: 1 });
const BASE_STACK = [EXISTING];
const TOUCH_TRIGGER = buildStackEntry({ id: 2, source_id: TOUCHED_ID });
const SECOND_TOUCH_TRIGGER = buildStackEntry({ id: 3, source_id: TOUCHED_ID });
const TOUCH_STACK = [EXISTING, TOUCH_TRIGGER];

function decisionState(
  options: DecisionOptions,
  defaults: { revision: number; ownTouch: OwnTouch | null },
): GameState {
  const {
    identity = DECISION_IDENTITY,
    window = 0,
    stack = BASE_STACK,
    turn = 1,
    phase = "PreCombatMain",
  } = options;
  const state = gameStateFactory.withPlayers(0, 1).priority(0).onTurn(turn).build();
  const derived: NonNullable<GameState["derived"]> = {
    ...state.derived,
    waiting_for_identity: identity,
  };
  if (window !== null) derived.priority_window_identity = window;
  const revision = "revision" in options ? options.revision : defaults.revision;
  if (revision !== undefined) derived.state_revision = revision;
  const ownTouch = "ownTouch" in options ? options.ownTouch : defaults.ownTouch;
  if (ownTouch) derived.own_touch = ownTouch;
  return { ...state, phase, stack, derived };
}

function installDecision(options: DecisionOptions = {}): void {
  const state = decisionState(
    { window: 0, stack: BASE_STACK, ...options },
    { revision: 10, ownTouch: null },
  );
  useGameStore.setState({
    gameState: state,
    waitingFor: state.waiting_for,
    viewerInteraction: options.viewerInteraction ?? null,
    gameSessionGeneration: 1,
    pendingUndoId: null,
    rewindCount: 0,
    events: options.events ?? [],
  });
}

function changeDecision(options: DecisionOptions = {}): void {
  const state = decisionState(
    {
      window: 1,
      stack: TOUCH_STACK,
      revision: 11,
      ownTouch: TOUCH_RECEIPT,
      ...options,
    },
    { revision: 11, ownTouch: TOUCH_RECEIPT },
  );
  useGameStore.setState({
    gameState: state,
    waitingFor: state.waiting_for,
    viewerInteraction: options.viewerInteraction ?? null,
    events: options.events ?? [],
  });
}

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

  function cleanCarry(pointerId: number): void {
    installDecision();
    const { control } = cardSeat("clean");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", pointerId)).toBe(true);
    changeDecision();
    carryOwnTouch(pointerId, TOUCH_TARGET);
    expect(pointer(control, "pointerup", pointerId)).toBe(true);
    expect(clickControl(control)).toBe(true);
    expect(clicks).toBe(1);
  }

  function expectPressRefused(
    control: Element,
    pointerId: number,
    clicks: () => number,
    liftTarget: Element = control,
    clickTarget: Element = control,
  ): void {
    expect(pointer(liftTarget, "pointerup", pointerId)).toBe(false);
    expect(clickControl(clickTarget)).toBe(false);
    expect(clicks()).toBe(0);
  }

  it("carries a press across the decision change its own applied touch caused: lift and click land", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 21)).toBe(true);
    changeDecision();
    carryOwnTouch(21, TOUCH_TARGET);
    expect(pointer(control, "pointerup", 21)).toBe(true);
    expect(clickControl(control)).toBe(true);
    expect(clicks).toBe(1);
  });

  it.each([
    { kind: "pile", anchor: "pile", carried: true },
    // A fan's count belongs to no one card, so no card's touch carries its press.
    { kind: "fan", anchor: "fan", carried: false },
  ])("a press on a $kind count beside the touched card is carried: $carried", ({ kind, anchor, carried }) => {
    installDecision();
    const { control: inside } = cardSeat("counted");
    const card = inside.closest<HTMLElement>("[data-permanent-card]")!;
    card.dataset.permanentCountAnchor = anchor;
    const slot = document.createElement("div");
    slot.className = "permanent-count-slot";
    card.replaceWith(slot);
    const count = document.createElement("button");
    count.dataset.permanentCount = kind;
    slot.append(card, count);
    let clicks = 0;
    count.addEventListener("click", () => { clicks += 1; });
    expect(pointer(count, "pointerdown", 22)).toBe(true);
    changeDecision();
    carryOwnTouch(22, TOUCH_TARGET);
    expect(pointer(count, "pointerup", 22)).toBe(carried);
    expect(clickControl(count)).toBe(carried);
    expect(clicks).toBe(carried ? 1 : 0);
  });

  it.each([
    ["directly after", 11, true],
    ["after another change", 12, false],
  ] as const)("judges a press whose touch is applied %s the player's touch of another card", (_name, from, carried) => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 21)).toBe(true);
    const origin = touchOrigin();
    const other = { object_id: 7, incarnation: 0 };
    changeDecision({ ownTouch: { target: other, from_revision: 10 } });
    carryPictures(other, origin);
    changeDecision({ window: from, revision: from + 1, ownTouch: { target: TOUCH_TARGET, from_revision: from } });
    carryOwnTouch(21, TOUCH_TARGET);
    pointer(control, "pointerup", 21);
    clickControl(control);
    expect(clicks).toBe(carried ? 1 : 0);
  });

  it("does not take another game's touch for the one before its own", () => {
    installDecision();
    const origin = touchOrigin();
    const other = { object_id: 7, incarnation: 0 };
    changeDecision({ ownTouch: { target: other, from_revision: 10 } });
    carryPictures(other, origin);
    // A new game comes to the same board numbers.
    installDecision();
    useGameStore.setState({ gameSessionGeneration: 2 });
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    pointer(control, "pointerdown", 21);
    changeDecision({ window: 2, revision: 12, ownTouch: { target: TOUCH_TARGET, from_revision: 11 } });
    carryOwnTouch(21, TOUCH_TARGET);
    pointer(control, "pointerup", 21);
    clickControl(control);
    expect(clicks).toBe(0);
  });

  it("refuses a press when another change alone replaced its decision", () => {
    cleanCarry(100);
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 22)).toBe(true);
    changeDecision();
    expectPressRefused(control, 22, () => clicks);
  });

  it("refuses a press when the receipt is absent", () => {
    cleanCarry(100);
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 23)).toBe(true);
    changeDecision({ ownTouch: null });
    carryOwnTouch(23, TOUCH_TARGET);
    expectPressRefused(control, 23, () => clicks);
  });

  const wrongReceiptCases: Array<[string, OwnTouch]> = [
    ["wrong object id", { target: { object_id: 99, incarnation: 0 }, from_revision: 10 }],
    ["wrong incarnation", { target: { object_id: TOUCHED_ID, incarnation: 1 }, from_revision: 10 }],
    ["wrong from_revision", { target: TOUCH_TARGET, from_revision: 9 }],
  ];
  it.each(wrongReceiptCases)("refuses a press when the receipt has %s", (_name, ownTouch) => {
    cleanCarry(100);
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 24)).toBe(true);
    changeDecision({ ownTouch });
    carryOwnTouch(24, TOUCH_TARGET);
    expectPressRefused(control, 24, () => clicks);
  });

  const missingRevisionCases: Array<[
    string,
    number | undefined,
    { target: { object_id: number; incarnation: number }; from_revision: number | undefined } | null,
  ]> = [
    ["revision missing at pointerdown and no receipt", undefined, null],
    ["revision missing at pointerdown with a receipt that lacks from_revision", undefined, { target: TOUCH_TARGET, from_revision: undefined }],
    ["revision missing at pointerdown", undefined, TOUCH_RECEIPT],
    ["receipt from_revision missing", 10, { target: TOUCH_TARGET, from_revision: undefined }],
  ];
  it.each(missingRevisionCases)("never matches missing revisions (%s)", (_name, revision, ownTouch) => {
    cleanCarry(100);
    installDecision({ revision });
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 25)).toBe(true);
    changeDecision({ ownTouch: ownTouch as OwnTouch | null });
    carryOwnTouch(25, TOUCH_TARGET);
    expectPressRefused(control, 25, () => clicks);
  });

  it("refuses a press when another pointer's touch carries", () => {
    cleanCarry(100);
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 27)).toBe(true);
    changeDecision();
    carryOwnTouch(28, TOUCH_TARGET);
    expectPressRefused(control, 27, () => clicks);
  });

  it.each(["leaves", "incarnation"] as const)(
    "refuses a press when the pressed card %s",
    (change) => {
      cleanCarry(100);
      installDecision();
      const { content, card, control } = cardSeat("a");
      let clicks = 0;
      control.addEventListener("click", () => { clicks += 1; });
      expect(pointer(control, "pointerdown", 29)).toBe(true);
      changeDecision();
      if (change === "leaves") {
        card.remove();
        carryOwnTouch(29, TOUCH_TARGET);
        expectPressRefused(control, 29, () => clicks, content, content);
      } else {
        card.dataset.objectIncarnation = "1";
        carryOwnTouch(29, TOUCH_TARGET);
        expectPressRefused(control, 29, () => clicks);
      }
    },
  );

  it("carries a press whose touch was sent before its down and applied after it", () => {
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 30)).toBe(true);
    changeDecision();
    carryOwnTouch(30, TOUCH_TARGET);
    expect(pointer(control, "pointerup", 30)).toBe(true);
    expect(clickControl(control)).toBe(true);
    expect(clicks).toBe(1);
  });

  it("refuses a press on another card pressed by a touch of the pressed pointer's other target", () => {
    cleanCarry(100);
    installDecision();
    const { control } = cardSeat("a", "1");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 31)).toBe(true);
    changeDecision();
    carryOwnTouch(31, TOUCH_TARGET);
    expectPressRefused(control, 31, () => clicks);
  });

  it("carries only the first of two clean touches during one press", () => {
    cleanCarry(100);
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 33)).toBe(true);
    changeDecision();
    carryOwnTouch(33, TOUCH_TARGET);
    const extra: DecisionOptions = {
      window: 2,
      revision: 12,
      ownTouch: { target: TOUCH_TARGET, from_revision: 11 },
      stack: [EXISTING, TOUCH_TRIGGER, SECOND_TOUCH_TRIGGER],
    };
    changeDecision(extra);
    carryOwnTouch(33, TOUCH_TARGET);
    expectPressRefused(control, 33, () => clicks);
  });

  it("refuses a press when the touch names the same card id at another incarnation", () => {
    cleanCarry(100);
    installDecision();
    const { control } = cardSeat("a");
    let clicks = 0;
    control.addEventListener("click", () => { clicks += 1; });
    expect(pointer(control, "pointerdown", 34)).toBe(true);
    const moved = { object_id: TOUCHED_ID, incarnation: 1 };
    changeDecision({
      ownTouch: { target: moved, from_revision: 10 },
    });
    carryOwnTouch(34, moved);
    expectPressRefused(control, 34, () => clicks);
  });
});
