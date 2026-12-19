import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { arrowAttachedToFocus } from "../../components/targeting/arrowVisuals.ts";
import { useArrowFocusTarget } from "../useArrowFocusTarget.ts";

function dispatchPointer(target: Element, type: "pointerover" | "pointerout", related?: Element) {
  act(() => {
    target.dispatchEvent(
      new MouseEvent(type, { bubbles: true, relatedTarget: related ?? null }),
    );
  });
}

function dispatchPointerType(target: EventTarget, type: string, pointerType: string) {
  act(() => {
    target.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerType }));
  });
}

function dispatchFocus(target: Element, type: "focusin" | "focusout") {
  act(() => {
    target.dispatchEvent(new Event(type, { bubbles: true }));
  });
}

function mountCard(id: string): HTMLDivElement {
  const card = document.createElement("div");
  card.dataset.objectId = id;
  card.innerHTML = "<span></span><span></span>";
  document.body.append(card);
  return card;
}

describe("useArrowFocusTarget", () => {
  afterEach(() => {
    cleanup();
    document.body.innerHTML = "";
  });

  it("reports a hovered card's object id", () => {
    const card = mountCard("7");
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchPointer(card.querySelector("span")!, "pointerover");
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });

  it("reports a player HUD, and reports an object inside the HUD", () => {
    const hud = document.createElement("div");
    hud.dataset.playerHud = "2";
    const entry = document.createElement("div");
    entry.dataset.objectId = "9";
    const child = document.createElement("span");
    entry.append(child);
    document.body.append(hud, entry);

    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchPointer(hud, "pointerover");
    expect(result.current).toEqual({ kind: "player", id: "2" });

    dispatchPointer(child, "pointerover");
    expect(result.current).toEqual({ kind: "object", id: "9" });
  });

  it("keeps the card focused while the pointer moves between its children", () => {
    const card = mountCard("7");
    const [first, second] = Array.from(card.querySelectorAll("span"));
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchPointer(first, "pointerover");
    dispatchPointer(first, "pointerout", second);
    expect(result.current).toEqual({ kind: "object", id: "7" });

    dispatchPointer(second, "pointerout");
    expect(result.current).toBeNull();
  });

  it("clears when the pointer leaves for another card", () => {
    const first = mountCard("7");
    const second = mountCard("8");
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchPointer(first, "pointerover");
    dispatchPointer(first, "pointerout", second);
    expect(result.current).toBeNull();

    dispatchPointer(second, "pointerover");
    expect(result.current).toEqual({ kind: "object", id: "8" });
  });

  it("tracks keyboard focus and clears it on focusout", () => {
    const card = mountCard("7");
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchFocus(card, "focusin");
    expect(result.current).toEqual({ kind: "object", id: "7" });

    dispatchFocus(card, "focusout");
    expect(result.current).toBeNull();
  });

  it("covers every member a collapsed group's representative stands for", () => {
    const representative = mountCard("7");
    representative.setAttribute("data-grouped-ids", "7 8 9");
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchPointer(representative.querySelector("span")!, "pointerover");

    expect(result.current).toEqual({ kind: "object", id: "7", ids: ["7", "8", "9"] });
    // An arrow whose attacker is the hidden member 8 stays legible.
    expect(arrowAttachedToFocus(result.current, { objectIds: [8] })).toBe(true);
    expect(arrowAttachedToFocus(result.current, { objectIds: [10] })).toBe(false);
  });

  it("covers a pile that lists grouped ids without a representative object id", () => {
    const pile = document.createElement("div");
    pile.dataset.groupedIds = "4 5 6";
    document.body.append(pile);
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchPointer(pile, "pointerover");

    expect(result.current).toEqual({ kind: "object", id: "4", ids: ["4", "5", "6"] });
    expect(arrowAttachedToFocus(result.current, { objectIds: [6] })).toBe(true);

    // A one-card pile represents one object and still focuses it.
    const single = document.createElement("div");
    single.dataset.groupedIds = "4";
    document.body.append(single);
    dispatchPointer(single, "pointerover");
    expect(result.current).toEqual({ kind: "object", id: "4" });
  });

  it("releases a touch focus on pointerup so a tapped card that leaves stops dimming", () => {
    const card = mountCard("7");
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchPointerType(card, "pointerover", "touch");
    expect(result.current).toEqual({ kind: "object", id: "7" });

    // The tap casts/activates the card; it is gone before any pointerout.
    card.remove();
    dispatchPointerType(document.body, "pointerup", "touch");
    expect(result.current).toBeNull();
  });

  it("releases a touch focus on pointercancel", () => {
    const card = mountCard("7");
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchPointerType(card, "pointerover", "touch");
    dispatchPointerType(card, "pointercancel", "touch");

    expect(result.current).toBeNull();
  });

  it("restores keyboard focus when the pointer leaves another card", () => {
    const focused = mountCard("7");
    const hovered = mountCard("8");
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchFocus(focused, "focusin");
    expect(result.current).toEqual({ kind: "object", id: "7" });

    dispatchPointer(hovered, "pointerover");
    expect(result.current).toEqual({ kind: "object", id: "8" });

    dispatchPointer(hovered, "pointerout");
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });

  it("lets keyboard blur, pointer leave and touch release end only their own focus", () => {
    const focused = mountCard("7");
    const hovered = mountCard("8");
    const { result } = renderHook(() => useArrowFocusTarget());

    dispatchFocus(focused, "focusin");
    dispatchPointer(hovered, "pointerover");
    expect(result.current).toEqual({ kind: "object", id: "8" });

    // Blurring the keyboard card leaves the hovered card lit.
    dispatchFocus(focused, "focusout");
    expect(result.current).toEqual({ kind: "object", id: "8" });

    dispatchPointer(hovered, "pointerout");
    expect(result.current).toBeNull();

    // A touch release drops the pointer focus but keeps the keyboard card.
    dispatchFocus(focused, "focusin");
    dispatchPointerType(hovered, "pointerover", "touch");
    expect(result.current).toEqual({ kind: "object", id: "8" });
    dispatchPointerType(hovered, "pointerup", "touch");
    expect(result.current).toEqual({ kind: "object", id: "7" });
  });
});
