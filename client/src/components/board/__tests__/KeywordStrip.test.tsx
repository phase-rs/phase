import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameAction, Keyword, KeywordView, WaitingFor } from "../../../adapter/types";
import { dispatchAction } from "../../../game/dispatch";
import { MARKER_LIST_ATTRIBUTE } from "../../../game/unTouch";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts";
import { useGameStore } from "../../../stores/gameStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTriggerTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory";
import { keywordMarkerOrigins, wardTwo } from "../../../test/fixtures/keywordMarkerOrigins";
import { KeywordStrip } from "../KeywordStrip";

vi.mock("../../../game/dispatch", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch")>(),
  dispatchAction: vi.fn(async () => {}),
}));

const cardName = "Serra Angel";
const markerName = "Keywords of Serra Angel";
const flying: KeywordView[] = [{ keyword: "Flying", origin: { kind: "printed" } }];
const memorialRows: KeywordView[] = (["Flying", "FirstStrike", "Vigilance", "Trample"] satisfies Keyword[]).map(
  (keyword) => ({ keyword, origin: { kind: "granted", source_name: "Akroma's Memorial" } }),
);
const escapeKey = { key: "Escape", code: "Escape" };
const optionalTrigger = buildTriggerTargetSelectionWaitingFor({
  data: {
    player: 0,
    target_slots: [buildTargetSelectionSlot({ optional: true })],
    target_constraints: [],
    selection: buildTargetSelectionProgress(),
  },
});
const declineTrigger: GameAction = { type: "ChooseTarget", data: { target: null } };

function KeyboardHarness({ showMarker }: { showMarker: boolean }) {
  useKeyboardShortcuts();
  return showMarker ? <KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" /> : null;
}

describe("KeywordStrip", () => {
  afterEach(async () => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
    await act(async () => {
      usePreferencesStore.getState().setLanguage("en");
    });
  });

  it.each<{
    label: string;
    waitingFor: WaitingFor;
    action: GameAction;
    removeMarker?: boolean;
    blur?: boolean;
  }>([
    { label: "an optional trigger", waitingFor: optionalTrigger, action: declineTrigger },
    { label: "an optional trigger after marker removal", waitingFor: optionalTrigger, action: declineTrigger, removeMarker: true },
    { label: "mana payment until window blur", waitingFor: buildManaPaymentWaitingFor(), action: { type: "CancelCast" }, blur: true },
  ])("does not pass a consumed Escape press through to $label", ({ waitingFor, action, removeMarker, blur }) => {
    const previous = useGameStore.getState();
    const dispatch = vi.fn().mockResolvedValue([]);
    vi.mocked(dispatchAction).mockClear();
    // Escape answers a prompt through the store, or cancels a cast through the animated dispatch.
    const sent = () => [...dispatch.mock.calls, ...vi.mocked(dispatchAction).mock.calls].map(([sentAction]) => sentAction);
    const gameState = buildGameState({ waiting_for: waitingFor });
    useGameStore.setState({ gameState, waitingFor, dispatch, stateHistory: [], viewerInteraction: null });
    try {
      const { rerender } = render(<KeyboardHarness showMarker />);
      fireEvent.click(screen.getByRole("button"));
      fireEvent.keyDown(screen.getByRole("dialog"), { ...escapeKey, repeat: false });
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      expect(sent()).toEqual([]);
      if (removeMarker) rerender(<KeyboardHarness showMarker={false} />);

      for (let n = 0; n < 2; n++) {
        fireEvent.keyDown(document.activeElement ?? document.body, { ...escapeKey, repeat: true });
      }
      expect(sent()).toEqual([]);

      if (blur) fireEvent.blur(window);
      else fireEvent.keyUp(document.activeElement ?? document.body, escapeKey);
      fireEvent.keyDown(document.activeElement ?? document.body, { ...escapeKey, repeat: false });
      expect(sent()).toEqual([action]);
    } finally {
      fireEvent.keyUp(document.body, escapeKey);
      useGameStore.setState(previous);
    }
  });

  it("passes Escape after mouse unpin and hover, but owns a keyboard-focused press until keyup", () => {
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    const gameKeyDown = vi.fn();
    const pointer = { pointerType: "mouse", isPrimary: true, button: 0, pointerId: 1 };
    const clickWithMouse = () => {
      fireEvent.pointerDown(trigger, pointer);
      act(() => trigger.focus()); // fireEvent.click does not run native pointer focus.
      fireEvent.pointerUp(trigger, pointer);
      fireEvent.click(trigger, { detail: 1 });
    };
    window.addEventListener("keydown", gameKeyDown);
    try {
      clickWithMouse();
      expect(screen.getByRole("dialog")).toBeVisible();
      clickWithMouse();
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      expect(trigger).toHaveFocus();

      fireEvent.pointerEnter(trigger, { pointerType: "mouse" });
      expect(screen.getByRole("tooltip")).toBeVisible();
      fireEvent.keyDown(trigger, escapeKey);
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
      expect(gameKeyDown).toHaveBeenCalledTimes(1);
      fireEvent.keyUp(trigger, escapeKey);
      gameKeyDown.mockClear();

      act(() => {
        trigger.blur();
        trigger.focus();
      });
      expect(screen.getByRole("tooltip")).toBeVisible();
      fireEvent.keyDown(trigger, escapeKey);
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
      fireEvent.keyDown(trigger, { ...escapeKey, repeat: true });
      fireEvent.keyDown(trigger, { ...escapeKey, repeat: true });
      expect(gameKeyDown).not.toHaveBeenCalled();
      fireEvent.keyUp(trigger, escapeKey);
      fireEvent.keyDown(trigger, escapeKey);
      expect(gameKeyDown).toHaveBeenCalledTimes(1);
    } finally {
      fireEvent.keyUp(trigger, escapeKey);
      window.removeEventListener("keydown", gameKeyDown);
    }
  });

  it("re-renders translated keyword details on a language change with unchanged props", async () => {
    const keywords: Keyword[] = [
      { Splice: { subtype: "Arcane", cost: { type: "Cost", shards: ["Blue"], generic: 1 } } },
      { Foretell: { type: "SelfManaCost" } },
      // Ronom Hulk: "Protection from snow" (typed protection quality, #11479).
      { Protection: { Filter: {
        type: "Typed",
        type_filters: [],
        controller: null,
        properties: [{ type: "HasSupertype", value: "Snow" }],
      } } },
    ];
    const props = {
      cardName,
      keywords: keywords.map((keyword): KeywordView => ({ keyword, origin: { kind: "unknown" } })),
      badgeSize: "24px",
    };

    const { rerender } = render(<KeywordStrip {...props} />);
    fireEvent.click(screen.getByRole("button", { name: markerName }));
    expect(within(screen.getByRole("dialog")).getByText("Splice onto Arcane {1}{U}")).toBeVisible();
    expect(within(screen.getByRole("dialog")).getByText("Foretell its mana cost")).toBeVisible();
    expect(within(screen.getByRole("dialog")).getByText("Protection from snow")).toBeVisible();

    await act(async () => {
      usePreferencesStore.getState().setLanguage("de");
    });
    rerender(<KeywordStrip {...props} />);

    expect(within(screen.getByRole("dialog")).getByText("Splice auf Arcane {1}{U}")).toBeVisible();
    expect(within(screen.getByRole("dialog")).getByText("Foretell seine Manakosten")).toBeVisible();
    expect(within(screen.getByRole("dialog")).getByText("Protection vor snow")).toBeVisible();
    expect(screen.queryByText("Splice onto Arcane {1}{U}")).not.toBeInTheDocument();
    expect(screen.getByRole("dialog")).toBeVisible();
  });

  it("preserves engine order and exposes every overflow name on hover and tap", () => {
    const keywords: KeywordView[] = [
      { keyword: "Reach", origin: { kind: "granted" } },
      ...flying,
      { keyword: "Haste", origin: { kind: "granted" } },
      { keyword: "Lifelink", origin: { kind: "granted" } },
      { keyword: "Vigilance", origin: { kind: "printed" } },
    ];
    render(<KeywordStrip cardName={cardName} keywords={keywords} badgeSize="11px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    expect(trigger.querySelectorAll("[data-keyword-icon]")).toHaveLength(2);
    expect([...trigger.querySelectorAll("[data-keyword-icon]")].map((node) => node.getAttribute("data-keyword-icon"))).toEqual(["Reach", "Flying"]);
    expect(within(trigger).getByText("+3")).toBeInTheDocument();
    fireEvent.pointerEnter(trigger, { pointerType: "mouse" });
    const tooltip = screen.getByRole("tooltip", { name: markerName });
    for (const name of ["Reach", "Flying", "Haste", "Lifelink", "Vigilance"]) expect(within(tooltip).getByText(name)).toBeVisible();
    fireEvent.click(trigger);
    expect(screen.getByRole("dialog")).toBeVisible();
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.keyUp(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    fireEvent.pointerDown(trigger, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 1 });
    fireEvent.pointerUp(trigger, { pointerType: "touch", pointerId: 1 });
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog")).getByText("Vigilance")).toBeVisible();
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it.each(keywordMarkerOrigins)("draws $row.origin.kind provenance on $card", ({ card, row, label, detail, boardOnlyDetail, shape, cause }) => {
    const name = cause ? "Face-down card" : card;
    render(<KeywordStrip cardName={name} keywords={[row]} badgeSize="24px" />);
    const trigger = screen.getByRole("button", { name: `Keywords of ${name}` });
    expect(trigger.querySelector("[data-marker-shape]")).toHaveAttribute("data-marker-shape", shape);
    expect(within(trigger).queryByText(/^\+/)).not.toBeInTheDocument();
    fireEvent.click(trigger);
    const item = within(screen.getByRole("dialog")).getByRole("listitem");
    expect(within(item).getByText(label)).toBeVisible();
    expect(item.querySelector("[data-marker-shape]")).toHaveAttribute("data-marker-shape", shape);
    const originText = boardOnlyDetail ?? detail;
    if (originText) expect(within(item).getByText(originText)).toBeVisible();
    else expect(item.textContent).toBe(label);
  });

  it("keeps different costs of a keyword on separate rows", () => {
    const otherWard: Keyword = { Ward: { type: "Mana", data: { type: "Cost", shards: [], generic: 3 } } };
    const name = "Adrix and Nev, Twincasters";
    render(<KeywordStrip cardName={name} keywords={[
      { keyword: wardTwo, origin: { kind: "printed" } },
      { keyword: otherWard, origin: { kind: "granted", source_name: "Storvald, Frost Giant Jarl" } },
    ]} badgeSize="24px" />);
    fireEvent.click(screen.getByRole("button", { name: `Keywords of ${name}` }));
    const rows = within(screen.getByRole("dialog")).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent("Ward {2}Printed");
    expect(rows[1]).toHaveTextContent("Ward {3}Granted(from Storvald, Frost Giant Jarl)");
  });

  it("keeps Black Knight's printed and granted protection separate in the strip", () => {
    const protections = keywordMarkerOrigins.slice(0, 2).map(({ row }) => row);
    render(<KeywordStrip cardName="Black Knight" keywords={[
      { keyword: "FirstStrike", origin: { kind: "printed" } },
      ...protections,
    ]} badgeSize="24px" />);
    const trigger = screen.getByRole("button", { name: "Keywords of Black Knight" });
    for (const [color, shape] of [["white", "circle"], ["red", "diamond"]]) {
      const marker = within(trigger).getByRole("img", { name: `Protection from ${color}` });
      expect(marker.querySelector("[data-marker-shape]")).toHaveAttribute("data-marker-shape", shape);
    }
    fireEvent.click(trigger);
    const rows = within(screen.getByRole("dialog")).getAllByRole("listitem");
    expect(rows[1]).toHaveTextContent("Protection from whitePrinted");
    expect(rows[2]).toHaveTextContent("Protection from redGranted(from Mother of Runes)");
  });

  it("names the granting source of a granted keyword, and only for granted ones", () => {
    render(<KeywordStrip cardName={cardName} keywords={[...flying, {
      keyword: "Haste", origin: { kind: "granted", source_name: "Akroma's Memorial" },
    }]} badgeSize="24px" />);
    fireEvent.click(screen.getByRole("button", { name: markerName }));
    const rows = within(screen.getByRole("dialog")).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent("FlyingPrinted");
    expect(rows[0]).not.toHaveTextContent("Akroma");
    expect(rows[1]).toHaveTextContent("HasteGranted(from Akroma's Memorial)");
  });

  it("leaves game shortcuts working while the trigger is focused and its list is closed, and keeps activation keys to itself", () => {
    const onKey = vi.fn();
    render(<div onKeyDown={onKey}><KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" /></div>);
    const trigger = screen.getByRole("button", { name: markerName });
    const pointer = { pointerType: "mouse", isPrimary: true, button: 0, pointerId: 1 };
    fireEvent.pointerDown(trigger, pointer);
    act(() => trigger.focus());
    fireEvent.pointerUp(trigger, pointer);
    expect(trigger).toHaveFocus();
    fireEvent.keyDown(trigger, { key: "f" });
    expect(onKey).toHaveBeenCalledOnce();
    fireEvent.keyDown(trigger, { key: "Enter" });
    expect(onKey).toHaveBeenCalledOnce();
  });

  it("describes the focus-visible tooltip and controls the pinned dialog", () => {
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    act(() => trigger.focus());
    expect(trigger).toHaveAccessibleDescription(/Flying/);
    expect(trigger).not.toHaveAttribute("aria-controls");
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-controls", screen.getByRole("dialog").id);
    expect(trigger).not.toHaveAttribute("aria-describedby");
  });

  it("keeps the focus-visible description after the pointer leaves the trigger and tooltip", () => {
    vi.useFakeTimers();
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    act(() => trigger.focus());
    const tooltip = screen.getByRole("tooltip");
    const description = trigger.getAttribute("aria-describedby");
    expect(trigger).toHaveAccessibleDescription(/Flying/);

    for (const element of [trigger, tooltip]) {
      fireEvent.pointerEnter(element, { pointerType: "mouse" });
      fireEvent.pointerLeave(element, { pointerType: "mouse" });
      act(() => vi.advanceTimersByTime(121));
      expect(tooltip).toBeVisible();
      expect(trigger).toHaveAttribute("aria-describedby", description);
    }

    act(() => trigger.blur());
    expect(tooltip).not.toBeInTheDocument();
    expect(trigger).not.toHaveAttribute("aria-describedby");
  });

  it.each([40, 104])("keeps an oversized tooltip off the trigger at y=%i", (triggerTop) => {
    vi.stubGlobal("visualViewport", Object.assign(new EventTarget(), {
      offsetLeft: 0, offsetTop: 0, width: 320, height: 160,
    }));
    const getStyle = window.getComputedStyle.bind(window);
    vi.spyOn(window, "getComputedStyle").mockImplementation((element, pseudo) =>
      element === document.documentElement
        ? { fontSize: "16px" } as CSSStyleDeclaration
        : getStyle(element, pseudo),
    );
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    const anchor = new DOMRect(40, triggerTop, 24, 24);
    vi.spyOn(trigger, "getBoundingClientRect").mockReturnValue(anchor);
    const getRect = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.getAttribute("role") !== "tooltip") return getRect.call(this);
      const height = Math.min(200, Number(/([\d.]+)px/.exec(this.style.maxHeight)?.[1] ?? 200));
      const top = parseFloat(this.style.top) - (this.style.transform === "translateY(-100%)" ? height : 0);
      Object.defineProperties(this, {
        clientHeight: { configurable: true, value: height },
        offsetHeight: { configurable: true, value: height },
        scrollHeight: { configurable: true, value: 200 },
      });
      return new DOMRect(parseFloat(this.style.left), top, 140, height);
    });
    fireEvent.pointerEnter(trigger, { pointerType: "mouse" });
    const box = screen.getByRole("tooltip").getBoundingClientRect();
    expect(box.height).toBeGreaterThan(0);
    expect(box.top).toBeGreaterThanOrEqual(8);
    expect(box.bottom).toBeLessThanOrEqual(152);
    if (triggerTop === 40) expect(box.top).toBeGreaterThanOrEqual(anchor.bottom + 8);
    else expect(box.bottom).toBeLessThanOrEqual(anchor.top - 8);
  });

  it("keeps a fractional tooltip capped above the trigger across repeated placements", () => {
    vi.stubGlobal("visualViewport", Object.assign(new EventTarget(), {
      offsetLeft: 0, offsetTop: 0, width: 320, height: 172,
    }));
    const getStyle = window.getComputedStyle.bind(window);
    vi.spyOn(window, "getComputedStyle").mockImplementation((element, pseudo) => {
      if (element === document.documentElement) return { fontSize: "16px" } as CSSStyleDeclaration;
      if (element.getAttribute("role") === "tooltip") {
        return { borderTopWidth: "0.8px", borderBottomWidth: "0.8px" } as CSSStyleDeclaration;
      }
      return getStyle(element, pseudo);
    });
    const observers: TestResizeObserver[] = [];
    class TestResizeObserver implements ResizeObserver {
      readonly targets = new Set<Element>();
      constructor(readonly callback: ResizeObserverCallback) { observers.push(this); }
      observe(target: Element) { this.targets.add(target); }
      unobserve(target: Element) { this.targets.delete(target); }
      disconnect() { this.targets.clear(); }
    }
    vi.stubGlobal("ResizeObserver", TestResizeObserver);
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    vi.spyOn(trigger, "getBoundingClientRect").mockReturnValue(new DOMRect(40, 114.2, 24, 24));
    const getRect = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.getAttribute("role") !== "tooltip") return getRect.call(this);
      const naturalHeight = 99.6;
      const height = Math.min(naturalHeight, Number(/([\d.]+)px/.exec(this.style.maxHeight)?.[1] ?? naturalHeight));
      const capped = height < naturalHeight;
      // The rounded border contribution shrinks from 2px to 1px under the cap.
      Object.defineProperties(this, {
        clientHeight: { configurable: true, value: capped ? 97 : 98 },
        offsetHeight: { configurable: true, value: capped ? 98 : 100 },
        scrollHeight: { configurable: true, value: 98 },
      });
      return new DOMRect(40, parseFloat(this.style.top), 140, height);
    });

    fireEvent.pointerEnter(trigger, { pointerType: "mouse" });
    const panel = screen.getByRole("tooltip");
    const observer = observers.find(({ targets }) => targets.has(panel));
    if (!observer) throw new Error("Expected a ResizeObserver for the tooltip");
    const placement = { left: "40px", top: "106.2px", maxHeight: "min(28rem, 98.2px)", transform: "translateY(-100%)" };
    expect(panel.style).toMatchObject(placement);
    for (let i = 0; i < 3; i++) {
      act(() => observer.callback([], observer));
      expect(panel.style).toMatchObject(placement);
    }
  });

  it("pins the named list on long press without activating the card or closing on release", () => {
    vi.useFakeTimers();
    const selectCard = vi.fn();
    const holdCard = vi.fn();
    render(<div onClick={selectCard} onPointerDown={holdCard}><KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" /></div>);
    const trigger = screen.getByRole("button", { name: markerName });
    fireEvent.pointerDown(trigger, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 7, clientX: 5, clientY: 5 });
    act(() => { vi.advanceTimersByTime(LONG_PRESS_DELAY_MS); });
    expect(within(screen.getByRole("dialog")).getByText("Flying")).toBeVisible();
    fireEvent.pointerUp(trigger, { pointerType: "touch", pointerId: 7 });
    fireEvent.pointerLeave(trigger, { pointerType: "touch", pointerId: 7 });
    fireEvent.click(trigger);
    act(() => { vi.advanceTimersByTime(200); });
    expect(screen.getByRole("dialog")).toBeVisible();
    expect(selectCard).not.toHaveBeenCalled();
    expect(holdCard).not.toHaveBeenCalled();
    fireEvent.keyDown(trigger, { key: "Enter" });
    fireEvent.click(trigger);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    fireEvent.click(trigger);
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("allows a click without a preceding press after dismissing a long-press list", () => {
    vi.useFakeTimers();
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    fireEvent.pointerDown(trigger, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 7, clientX: 5, clientY: 5 });
    act(() => { vi.advanceTimersByTime(LONG_PRESS_DELAY_MS); });
    fireEvent.pointerUp(trigger, { pointerType: "touch", pointerId: 7 });
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    fireEvent.keyUp(trigger, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    fireEvent.click(trigger);
    expect(screen.getByRole("dialog")).toBeVisible();
  });

  it("does not reopen the list on release after Escape dismisses an active hold", () => {
    vi.useFakeTimers();
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    fireEvent.pointerDown(trigger, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 7, clientX: 5, clientY: 5 });
    act(() => { vi.advanceTimersByTime(LONG_PRESS_DELAY_MS); });
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    fireEvent.keyUp(trigger, { key: "Escape" });
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    fireEvent.pointerUp(trigger, { pointerType: "touch", pointerId: 7 });
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "false");
  });

  it("cancels a hold when the finger scrolls, and a plain tap still opens the list", () => {
    vi.useFakeTimers();
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    fireEvent.pointerDown(trigger, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 7, clientX: 5, clientY: 5 });
    fireEvent.pointerMove(trigger, { pointerType: "touch", pointerId: 7, clientX: 30, clientY: 5 });
    act(() => { vi.advanceTimersByTime(LONG_PRESS_DELAY_MS); });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    fireEvent.click(trigger);
    expect(screen.getByRole("dialog")).toBeVisible();
  });

  it("focuses a keyboard-pinned board list in document.body and keeps it open when its text is touched", () => {
    render(<KeywordStrip cardName="Grizzly Bears" keywords={memorialRows} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: "Keywords of Grizzly Bears" });
    expect(within(trigger).getByText("+2")).toBeInTheDocument();
    fireEvent.keyDown(trigger, { key: "Enter" });
    fireEvent.click(trigger);
    const panel = screen.getByRole("dialog");
    expect(panel.parentElement).toBe(document.body);
    expect(panel).toHaveFocus();
    fireEvent.blur(trigger, { relatedTarget: null });
    fireEvent.pointerDown(within(panel).getByText("Flying"));
    expect(panel).toBeVisible();
    fireEvent.keyDown(panel, { key: "Escape" });
    fireEvent.keyUp(trigger, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("does not consume the game's Escape while the list is only mouse-hovered", () => {
    const escape = vi.fn();
    window.addEventListener("keydown", escape);
    try {
      render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
      fireEvent.pointerEnter(screen.getByRole("button", { name: markerName }), { pointerType: "mouse" });
      expect(screen.getByRole("tooltip")).toBeVisible();
      fireEvent.keyDown(document.body, { key: "Escape" });
      expect(escape).toHaveBeenCalledOnce();
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    } finally {
      window.removeEventListener("keydown", escape);
    }
  });

  it.each(["mouse", "pen", "touch"])("keeps %s ownership when pressing an already keyboard-focused trigger", (pointerType) => {
    const escape = vi.fn();
    window.addEventListener("keydown", escape);
    try {
      render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
      const trigger = screen.getByRole("button", { name: markerName });
      act(() => trigger.focus());
      expect(screen.getByRole("tooltip")).toBeVisible();
      const pointer = { pointerType, isPrimary: true, button: 0, pointerId: 1 };
      fireEvent.pointerDown(trigger, pointer);
      fireEvent.pointerUp(trigger, pointer);
      fireEvent.keyDown(trigger, escapeKey);
      expect(escape).toHaveBeenCalledOnce();
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    } finally {
      fireEvent.keyUp(document.body, escapeKey);
      window.removeEventListener("keydown", escape);
    }
  });

  it("cancels a contextmenu after right-button release on both the trigger and its panel", () => {
    const boardMenu = vi.fn();
    render(<div onContextMenu={boardMenu}><KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" /></div>);
    const trigger = screen.getByRole("button", { name: markerName });
    fireEvent.click(trigger);
    const panel = screen.getByRole("dialog");
    for (const target of [trigger, panel]) {
      const pointer = { pointerType: "mouse", isPrimary: true, button: 2, pointerId: 1 };
      fireEvent.pointerDown(target, pointer);
      fireEvent.pointerUp(target, pointer);
      const menu = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2 });
      fireEvent(target, menu);
      expect(menu.defaultPrevented).toBe(true);
    }
    expect(boardMenu).not.toHaveBeenCalled();
  });

  it.each([
    { origin: "mouse", clickElsewhere: false, opens: false },
    { origin: "keyboard", clickElsewhere: false, opens: true },
    { origin: "mouse", clickElsewhere: true, opens: true },
  ])("restores $origin focus after window blur (clicked elsewhere: $clickElsewhere)", ({ origin, clickElsewhere, opens }) => {
    const gameKeyDown = vi.fn();
    render(
      <div onKeyDown={gameKeyDown}>
        <KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />
        <p>Elsewhere on the board</p>
      </div>,
    );
    const trigger = screen.getByRole("button", { name: markerName });
    try {
      if (origin === "mouse") {
        const pointer = { pointerType: "mouse", isPrimary: true, button: 0, pointerId: 1 };
        const clickTrigger = () => {
          fireEvent.pointerDown(trigger, pointer);
          act(() => trigger.focus());
          fireEvent.pointerUp(trigger, pointer);
          fireEvent.click(trigger, { detail: 1 });
        };
        clickTrigger();
        expect(screen.getByRole("dialog")).toBeVisible();
        clickTrigger();
        expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      } else {
        act(() => trigger.focus());
        expect(screen.getByRole("tooltip")).toBeVisible();
      }

      // Window blur leaves the DOM's active element in place.
      fireEvent.blur(trigger, { relatedTarget: null });
      expect(trigger).toHaveFocus();
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();

      if (clickElsewhere) {
        // A click on non-focusable board space really moves focus off the trigger.
        const outside = screen.getByText("Elsewhere on the board");
        fireEvent.pointerDown(outside);
        act(() => trigger.blur());
        fireEvent.click(outside);
        expect(trigger).not.toHaveFocus();
        act(() => trigger.focus()); // Tab back from the board.
      } else {
        fireEvent.focus(trigger, { relatedTarget: null });
      }

      if (opens) expect(screen.getByRole("tooltip")).toBeVisible();
      else expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
      fireEvent.keyDown(trigger, escapeKey);
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
      expect(gameKeyDown).toHaveBeenCalledTimes(opens ? 0 : 1);
    } finally {
      fireEvent.keyUp(trigger, escapeKey);
    }
  });

  it("marks both the hover and pinned panels as marker lists for touch tracking", () => {
    render(<KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />);
    const trigger = screen.getByRole("button", { name: markerName });
    fireEvent.pointerEnter(trigger, { pointerType: "mouse" });
    expect(screen.getByRole("tooltip", { name: markerName })).toHaveAttribute(MARKER_LIST_ATTRIBUTE);
    fireEvent.click(trigger);
    expect(screen.getByRole("dialog", { name: markerName })).toHaveAttribute(MARKER_LIST_ATTRIBUTE);
  });

  it("bubbles trigger moves and marker ends to window, but blocks list moves and trigger presses", () => {
    const onCardPress = vi.fn();
    render(
      <div onPointerDown={onCardPress} onClick={onCardPress}>
        <KeywordStrip cardName={cardName} keywords={flying} badgeSize="16px" />
      </div>,
    );
    const trigger = screen.getByRole("button", { name: markerName });
    const pointer = { pointerType: "mouse", isPrimary: true, button: 0, pointerId: 1 };
    const received: [string, EventTarget | null][] = [];
    const record = (event: Event) => { received.push([event.type, event.target]); };
    const types = ["pointermove", "pointerup", "pointercancel"];
    for (const type of types) window.addEventListener(type, record);
    try {
      fireEvent.pointerDown(trigger, pointer);
      fireEvent.pointerMove(trigger, pointer);
      fireEvent.pointerUp(trigger, pointer);
      fireEvent.pointerDown(trigger, pointer);
      fireEvent.pointerCancel(trigger, pointer);
      fireEvent.click(trigger);
      expect(onCardPress).not.toHaveBeenCalled();

      const list = screen.getByRole("dialog", { name: markerName });
      fireEvent.pointerMove(list, pointer);
      fireEvent.pointerUp(list, pointer);
      fireEvent.pointerCancel(list, pointer);
      expect(received).toEqual([
        ["pointermove", trigger],
        ["pointerup", trigger],
        ["pointercancel", trigger],
        ["pointerup", list],
        ["pointercancel", list],
      ]);
    } finally {
      for (const type of types) window.removeEventListener(type, record);
    }
  });
});
