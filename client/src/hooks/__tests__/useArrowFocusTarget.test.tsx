import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { arrowAttachedToFocus, type ArrowEndpoints } from "../../components/targeting/arrowVisuals.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { ARROW_FOCUS_REST_MS, useArrowFocusTarget } from "../useArrowFocusTarget.ts";

/** One arrow from card 7 to player 2, and one from card 8 to card 9. */
const ARROWS: readonly ArrowEndpoints[] = [
  { objectIds: [7], playerIds: [2] },
  { objectIds: [8, 9] },
];

function dispatchPointer(target: EventTarget, type: string, { related, pointerType = "mouse", x = 0 }: { related?: Element; pointerType?: string; x?: number } = {}) {
  act(() => {
    target.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerType, clientX: x, relatedTarget: related ?? null }));
  });
}

function dispatchFocus(target: Element, type: "focusin" | "focusout", byKeyboard = true) {
  vi.spyOn(target, "matches").mockImplementation((selector) => selector === ":focus-visible" && byKeyboard);
  act(() => {
    target.dispatchEvent(new Event(type, { bubbles: true }));
  });
}

function wait(ms: number) {
  act(() => {
    vi.advanceTimersByTime(ms);
  });
}

/** The frame that must follow a rest before it counts. */
const FRAME_MS = 16;
const rest = () => wait(ARROW_FOCUS_REST_MS + FRAME_MS);

function mountCard(id: string): HTMLDivElement {
  const card = document.createElement("div");
  card.dataset.objectId = id;
  card.innerHTML = "<span></span><span></span>";
  document.body.append(card);
  return card;
}

const renderFocus = (arrows = ARROWS) => renderHook(() => useArrowFocusTarget(arrows));

describe("useArrowFocusTarget", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    const gameState = buildGameState();
    useGameStore.setState({ gameMode: "local", gameState, waitingFor: { type: "Priority", data: { player: 0 } } });
  });

  afterEach(() => {
    cleanup();
    document.body.innerHTML = "";
    useGameStore.setState({ gameState: null, waitingFor: null });
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it("answers once the mouse has rested on a card with an arrow", () => {
    const card = mountCard("7");
    const { result } = renderFocus();

    dispatchPointer(card.querySelector("span")!, "pointerover");
    wait(ARROW_FOCUS_REST_MS - 1);
    expect(result.current).toBeNull();

    wait(1 + FRAME_MS);
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });

  it("never answers while the mouse crosses nine cards", () => {
    const cards = Array.from({ length: 9 }, (_, index) => mountCard(String(index + 1)));
    const seen: unknown[] = [];
    renderHook(() => { seen.push(useArrowFocusTarget(ARROWS)); });

    cards.forEach((card, index) => {
      dispatchPointer(card, "pointerover");
      wait(ARROW_FOCUS_REST_MS / 2);
      dispatchPointer(card, "pointerout", { related: cards[index + 1] });
    });
    wait(1000);

    expect(seen.every((target) => target === null)).toBe(true);
  });

  it("waits for a mouse that moves slowly across one wide card to hold still", () => {
    const card = mountCard("7");
    const { result } = renderFocus();

    dispatchPointer(card, "pointerover");
    for (let x = 0; x <= 300; x += 30) {
      dispatchPointer(card, "pointermove", { x });
      wait(ARROW_FOCUS_REST_MS / 4);
      expect(result.current).toBeNull();
    }

    // A trembling hand is still resting.
    for (let step = 0; step < 4; step++) {
      dispatchPointer(card, "pointermove", { x: 300 + (step % 2) * 3 });
      wait(ARROW_FOCUS_REST_MS / 4);
    }
    wait(FRAME_MS);
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });

  it("does not take a mouse whose moves arrive late for a resting one", () => {
    const card = mountCard("7");
    const { result } = renderFocus();

    // The page was busy: the rest ran out before the waiting move was delivered.
    dispatchPointer(card, "pointerover");
    wait(ARROW_FOCUS_REST_MS);
    dispatchPointer(card, "pointermove", { x: 80 });
    wait(FRAME_MS * 2);
    expect(result.current).toBeNull();

    rest();
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });

  it("ignores a card, player or pile that no drawn arrow belongs to", () => {
    const { result } = renderFocus();

    dispatchPointer(mountCard("30"), "pointerover");
    wait(1000);
    expect(result.current).toBeNull();
  });

  it("reports a player HUD", () => {
    const hud = document.createElement("div");
    hud.dataset.playerHud = "2";
    document.body.append(hud);
    const { result } = renderFocus();

    dispatchPointer(hud, "pointerover");
    rest();
    expect(result.current).toEqual({ kind: "player", id: "2" });
  });

  it("keeps the card while the pointer moves between its children", () => {
    const card = mountCard("7");
    const [first, second] = Array.from(card.querySelectorAll("span"));
    const { result } = renderFocus();

    dispatchPointer(first, "pointerover");
    wait(ARROW_FOCUS_REST_MS / 2);
    dispatchPointer(first, "pointerout", { related: second });
    dispatchPointer(second, "pointerover");
    wait(ARROW_FOCUS_REST_MS / 2 + FRAME_MS);
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });

  it("goes from one card straight to the next without letting go in between", () => {
    const first = mountCard("7");
    const second = mountCard("8");
    const { result } = renderFocus();
    dispatchPointer(first, "pointerover");
    rest();

    dispatchPointer(first, "pointerout", { related: second });
    dispatchPointer(second, "pointerover");
    wait(ARROW_FOCUS_REST_MS - 1);
    expect(result.current).toEqual({ kind: "object", id: "7" });

    wait(1 + FRAME_MS);
    expect(result.current).toEqual({ kind: "object", id: "8" });

    dispatchPointer(second, "pointerout");
    rest();
    expect(result.current).toBeNull();
  });

  it("gives every layer the same answer, whichever of them draws the arrow", () => {
    const card = mountCard("40");
    const attacks = renderFocus();
    const blocks = renderFocus([{ objectIds: [40, 7] }]);

    dispatchPointer(card, "pointerover");
    rest();
    expect(blocks.result.current).toEqual({ kind: "object", id: "40" });
    expect(attacks.result.current).toEqual({ kind: "object", id: "40" });

    blocks.unmount();
    expect(attacks.result.current).toBeNull();
  });

  it.each(["DeclareAttackers", "DeclareBlockers", "TargetSelection"] as const)("stays quiet while the viewer answers %s", (type) => {
    const card = mountCard("7");
    const { result } = renderFocus();
    dispatchPointer(card, "pointerover");
    rest();
    expect(result.current).not.toBeNull();

    act(() => {
      useGameStore.setState({ waitingFor: { type, data: { player: 0 } } as never });
    });
    expect(result.current).toBeNull();
  });

  it("covers every member a collapsed group's representative stands for", () => {
    const representative = mountCard("6");
    representative.setAttribute("data-grouped-ids", "6 7 11");
    const { result } = renderFocus();

    dispatchPointer(representative.querySelector("span")!, "pointerover");
    rest();

    expect(result.current).toEqual({ kind: "object", id: "6", ids: ["6", "7", "11"] });
    // An arrow whose attacker is the hidden member 7 stays legible.
    expect(arrowAttachedToFocus(result.current, { objectIds: [7] })).toBe(true);
    expect(arrowAttachedToFocus(result.current, { objectIds: [10] })).toBe(false);
  });

  it("covers a pile that lists grouped ids without a representative object id", () => {
    const pile = document.createElement("div");
    pile.dataset.groupedIds = "4 5 7";
    document.body.append(pile);
    const { result } = renderFocus();

    dispatchPointer(pile, "pointerover");
    rest();
    expect(result.current).toEqual({ kind: "object", id: "4", ids: ["4", "5", "7"] });

    // A one-card pile represents one object.
    const single = document.createElement("div");
    single.dataset.groupedIds = "8";
    document.body.append(single);
    dispatchPointer(single, "pointerover");
    rest();
    expect(result.current).toEqual({ kind: "object", id: "8" });
  });

  it("ignores a tap, and answers a finger that holds until it lifts or is cancelled", () => {
    const card = mountCard("7");
    const { result } = renderFocus();

    dispatchPointer(card, "pointerover", { pointerType: "touch" });
    wait(ARROW_FOCUS_REST_MS / 2);
    dispatchPointer(card, "pointerup", { pointerType: "touch" });
    wait(1000);
    expect(result.current).toBeNull();

    for (const end of ["pointerup", "pointercancel"]) {
      dispatchPointer(card, "pointerover", { pointerType: "touch" });
      rest();
      expect(result.current).toEqual({ kind: "object", id: "7" });
      // The card may be gone before any pointerout.
      dispatchPointer(document.body, end, { pointerType: "touch" });
      rest();
      expect(result.current).toBeNull();
    }
  });

  it("ignores the hover a browser reports when the board slides under a lifted finger", () => {
    const button = mountCard("50");
    const card = mountCard("7");
    const { result } = renderFocus();

    dispatchPointer(button, "pointerdown", { pointerType: "touch" });
    dispatchPointer(button, "pointerup", { pointerType: "touch" });
    dispatchPointer(card, "pointerover");
    wait(1000);
    expect(result.current).toBeNull();

    // A mouse that really moves counts again.
    dispatchPointer(card, "pointermove");
    rest();
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });

  it("follows focus moved with the keyboard, but not the focus a click or tap leaves behind", () => {
    const card = mountCard("7");
    const { result } = renderFocus();

    dispatchFocus(card, "focusin", false);
    wait(1000);
    expect(result.current).toBeNull();

    dispatchFocus(card, "focusin");
    rest();
    expect(result.current).toEqual({ kind: "object", id: "7" });

    dispatchFocus(card, "focusout");
    rest();
    expect(result.current).toBeNull();
  });

  it("returns to the keyboard's card when the pointer leaves another", () => {
    const focused = mountCard("7");
    const hovered = mountCard("8");
    const { result } = renderFocus();

    dispatchFocus(focused, "focusin");
    dispatchPointer(hovered, "pointerover");
    rest();
    expect(result.current).toEqual({ kind: "object", id: "8" });

    dispatchPointer(hovered, "pointerout");
    rest();
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });
});
