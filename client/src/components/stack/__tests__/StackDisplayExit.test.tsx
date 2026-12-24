import type { ReactNode } from "react";
import { act } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

// Motion caches the media-query listener and captures RAF. Install both browser
// controls before imports; keep the real JS driver rather than Happy DOM's WAAPI.
const browser = vi.hoisted(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance", "requestAnimationFrame", "cancelAnimationFrame"] });
  const preference = { matches: false };
  const listeners = new Set<() => void>();
  const matchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: vi.fn((query: string) => ({
      get matches() { return query === "(prefers-reduced-motion)" && preference.matches; },
      media: query,
      addEventListener: (_type: string, listener: () => void) => { listeners.add(listener); },
      removeEventListener: (_type: string, listener: () => void) => { listeners.delete(listener); },
      addListener: (listener: () => void) => { listeners.add(listener); },
      removeListener: (listener: () => void) => { listeners.delete(listener); },
    })),
  });
  const animate = Object.getOwnPropertyDescriptor(Element.prototype, "animate");
  const htmlAnimate = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
  Reflect.deleteProperty(Element.prototype, "animate");
  Reflect.deleteProperty(HTMLElement.prototype, "animate");
  return { animate, htmlAnimate, matchMedia, preference, listeners };
});

import { StackDisplay } from "../StackDisplay.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

const { dispatchActionMock } = vi.hoisted(() => ({ dispatchActionMock: vi.fn() }));
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <div data-testid="dock">{children}</div>,
}));

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
});

afterAll(() => {
  vi.useRealTimers();
  if (browser.matchMedia) Object.defineProperty(window, "matchMedia", browser.matchMedia);
  else Reflect.deleteProperty(window, "matchMedia");
  if (browser.animate) Object.defineProperty(Element.prototype, "animate", browser.animate);
  if (browser.htmlAnimate) Object.defineProperty(HTMLElement.prototype, "animate", browser.htmlAnimate);
});

it("retains the final panel for an ordinary exit but removes it within two frames with reduced motion", async () => {
  const preferences = usePreferencesStore.getState();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    for (const reduced of [false, true]) {
      browser.preference.matches = reduced;
      act(() => { for (const listener of browser.listeners) listener(); });
      const entry = buildStackEntry({ id: 10, source_id: 10, controller: 0,
        kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
      setGameStoreForTest({ gameState: gameStateFactory.withStack(entry).build() });
      const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
      // Reach guard: the entrance is finished before asking it to leave.
      expect(screen.getByTestId("stack-panel").parentElement).toHaveStyle({ opacity: "1" });
      setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
      await act(async () => { await vi.advanceTimersByTimeAsync(32); });
      if (reduced) {
        expect(container).toBeEmptyDOMElement();
      } else {
        // Reject the old early return, not just an exit that eventually finishes.
        expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
        expect(document.querySelector('[data-stack-entry="10"]')).not.toBeNull();
        await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
        expect(container).toBeEmptyDOMElement();
      }
      cleanup();
    }
    const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(container).toBeEmptyDOMElement();
  } finally {
    usePreferencesStore.setState(preferences);
  }
});

it.each(["left", "right"] as const)("makes the departing %s-docked panel inert without changing the next panel", async (side) => {
  const preferences = usePreferencesStore.getState();
  const ui = useUiStore.getState();
  const persisted = localStorage.getItem("phase-preferences");
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  dispatchActionMock.mockClear();
  usePreferencesStore.setState({ stackDockSide: side, animationSpeedMultiplier: 1 });
  try {
    const entry = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
    const state = gameStateFactory.withStack(entry).build();
    setGameStoreForTest({ gameState: state });
    const boardClick = vi.fn();
    render(<>
      <button type="button" onClick={boardClick}>Board beneath stack</button>
      <StackDisplay effectiveMultiplayerBoardLayout="focused" />
    </>);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const dock = screen.getByRole("button", { name: side === "left" ? "Dock stack on the right" : "Dock stack on the left" });
    const collapse = screen.getByRole("button", { name: "Collapse stack panel" });
    const card = document.querySelector<HTMLElement>('[data-stack-entry="10"]')!;
    const inspected = useUiStore.getState().inspectedObjectId;
    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(dock.closest("[inert]")).not.toBeNull();
    // fireEvent bypasses native inert hit-testing; the live capture boundary
    // also prevents stale/programmatic clicks from reaching retained handlers.
    fireEvent.click(dock);
    fireEvent.click(collapse);
    fireEvent.click(card);
    fireEvent.click(screen.getByRole("button", { name: "Board beneath stack" }));
    expect(boardClick).toHaveBeenCalledTimes(1);
    expect(usePreferencesStore.getState().stackDockSide).toBe(side);
    expect(useUiStore.getState().inspectedObjectId).toBe(inspected);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    expect(screen.queryByTestId("stack-panel")).not.toBeInTheDocument();
    setGameStoreForTest({ gameState: state });
    expect(screen.getByRole("button", { name: "Collapse stack panel" })).toBeInTheDocument();
    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();
  } finally {
    usePreferencesStore.setState(preferences);
    useUiStore.setState(ui);
    if (persisted === null) localStorage.removeItem("phase-preferences");
    else localStorage.setItem("phase-preferences", persisted);
  }
});

it.each(["click", "Enter", "Space"] as const)("keeps the portaled targets dialog's Close working via %s during stack exit", async (activation) => {
  const preferences = usePreferencesStore.getState();
  const ui = useUiStore.getState();
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  // Testing Library only advances a faked clock through a `jest` global;
  // without it every awaited user event waits on a timer that never fires.
  vi.stubGlobal("jest", { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    const entry = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
    const state = gameStateFactory.withStack(entry).params({ derived: {
      stack_entry_details: {
        "10": {
          source_name: "Stack spell", kind_label: "Spell", controller: 0,
          targets: [
            { target: { Player: 1 }, label: "Opponent" },
            { target: { Object: 90 }, label: "Target creature" },
            { target: { Object: 91 }, label: "Target creature" },
          ],
        },
      },
    } }).build();
    setGameStoreForTest({ gameState: state });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    fireEvent.click(screen.getByRole("button", { name: "+1 more" }));
    const dialog = screen.getByRole("dialog", { name: "All targets" });
    expect(dialog).toHaveFocus();

    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(screen.getByTestId("stack-panel").closest("[inert]")).not.toBeNull();
    expect(dialog).toBeInTheDocument();
    expect(dialog.closest("[inert]")).toBeNull();
    const close = within(dialog).getByRole("button", { name: "Close" });
    if (activation === "click") {
      await user.click(close);
    } else {
      await user.tab();
      expect(close).toHaveFocus();
      await user.keyboard(activation === "Enter" ? "{Enter}" : " ");
    }
    expect(screen.queryByRole("dialog", { name: "All targets" })).not.toBeInTheDocument();
    // The control closed it; completion of the exit did not unmount it for us.
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    expect(screen.queryByTestId("stack-panel")).not.toBeInTheDocument();
  } finally {
    vi.unstubAllGlobals();
    usePreferencesStore.setState(preferences);
    useUiStore.setState(ui);
  }
});

// Found under Sol's sixth round: a card leaving a stack that stays never left the page when it
// had no bubble showing (a spell, or an ability whose bubble was shut). Its bubble's presence,
// mounted empty, held the card's exit open, so it stayed there, invisible, for good.
it.each([
  ["a spell", "spell", false],
  ["an ability with its bubble shut", "ability", false],
  ["an ability with its bubble open", "ability", true],
] as const)("removes %s from the page once it leaves a stack that stays", async (_name, kind, bubbleOpen) => {
  const preferences = usePreferencesStore.getState();
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    const build = (id: number) => buildStackEntry({ id, source_id: id, controller: 0,
      kind: kind === "spell"
        ? { type: "Spell", data: { card_id: id, actual_mana_spent: 0 } }
        : { type: "TriggeredAbility", data: { source_id: id, ability: { targets: [] }, source_name: `Source ${id}` } } });
    const leaving = build(10);
    const staying = build(11);
    // The last entry resolves next and shows its bubble.
    const before = bubbleOpen ? [staying, leaving] : [leaving, staying];
    setGameStoreForTest({ gameState: gameStateFactory.withStack(...before).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    // Reach guard: the leaving card's bubble is open or shut as named.
    const leavingCallout = () => document.querySelector('[data-stack-entry="10"]')
      ?.getAttribute("aria-describedby");
    expect(screen.queryAllByTestId("stack-callout").length).toBe(kind === "ability" ? 1 : 0);
    if (kind === "ability") expect(Boolean(leavingCallout())).toBe(bubbleOpen);
    setGameStoreForTest({ gameState: gameStateFactory.withStack(staying).build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    // Reach guard: it is leaving, not gone at once.
    expect(document.querySelector('[data-stack-entry="10"]')).not.toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(document.querySelector('[data-stack-entry="10"]')).toBeNull();
    expect(document.querySelector('[data-stack-entry="11"]')).not.toBeNull();
  } finally {
    usePreferencesStore.setState(preferences);
  }
});

// Sol, 2026-12-06 (sixth round): an entry that resolves while another stays takes its open
// targets dialog with it, and focus in that dialog goes to the stack panel, not the page. Tab
// then reaches a surviving control without reopening the departed card's preview.
it("closes a departing entry's keyboard-opened targets dialog and hands focus to the panel", async () => {
  const preferences = usePreferencesStore.getState();
  const ui = useUiStore.getState();
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  vi.stubGlobal("jest", { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    useUiStore.getState().dismissPreview();
    const leaving = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
    const staying = buildStackEntry({ id: 11, source_id: 11, controller: 0,
      kind: { type: "Spell", data: { card_id: 2, actual_mana_spent: 0 } } });
    const details = {
      "10": {
        source_name: "Leaving spell", kind_label: "Spell", controller: 0,
        targets: [
          { target: { Player: 0 }, label: "You" },
          { target: { Player: 1 }, label: "Opponent" },
          { target: { Object: 90 }, label: "Target creature" },
        ],
      },
      "11": { source_name: "Staying spell", kind_label: "Spell", controller: 0, targets: [] },
    };
    setGameStoreForTest({ gameState: gameStateFactory.withStack(leaving, staying)
      .params({ derived: { stack_entry_details: details } }).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const panel = screen.getByTestId("stack-panel");
    const opener = screen.getByRole("button", { name: "+1 more" });
    act(() => opener.focus());
    await user.keyboard("{Enter}");
    // Reach guard: the dialog is open and holds focus.
    expect(screen.getByRole("dialog", { name: "All targets" })).toHaveFocus();
    useUiStore.getState().dismissPreview();

    setGameStoreForTest({ gameState: gameStateFactory.withStack(staying)
      .params({ derived: { stack_entry_details: details } }).build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    // During the departed entry's exit: it is still drawn, its dialog is gone, focus is on the panel.
    expect(document.querySelector('[data-stack-entry="10"]')).not.toBeNull();
    expect(screen.queryByRole("dialog", { name: "All targets" })).not.toBeInTheDocument();
    expect(panel).toHaveFocus();
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    // After it unmounts: still on the panel.
    expect(document.querySelector('[data-stack-entry="10"]')).toBeNull();
    expect(panel).toHaveFocus();
    await user.tab();
    const active = document.activeElement as HTMLElement;
    expect(panel.contains(active)).toBe(true);
    expect(active).not.toBe(panel);
  } finally {
    vi.unstubAllGlobals();
    usePreferencesStore.setState(preferences);
    useUiStore.setState(ui);
    useUiStore.getState().dismissPreview();
  }
});

// The same for a menu in the departing ability's open bubble, which leaves through the bubble's
// own exit: the auto-pass menu closes during the exit, and focus in it goes to the panel.
it("closes the auto-pass menu in a departing ability's bubble and hands focus to the panel", async () => {
  const preferences = usePreferencesStore.getState();
  const ui = useUiStore.getState();
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  vi.stubGlobal("jest", { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    useUiStore.getState().dismissPreview();
    const build = (id: number) => buildStackEntry({ id, source_id: id, controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: id, ability: { targets: [] }, source_name: `Source ${id}` } } });
    const leaving = build(10);
    const staying = build(11);
    // The last entry resolves next and shows its bubble.
    setGameStoreForTest({ gameState: gameStateFactory.withStack(staying, leaving).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const panel = screen.getByTestId("stack-panel");
    const bubble = screen.getByTestId("stack-callout");
    // Reach guard: the open bubble is the leaving entry's.
    expect(document.querySelector('[data-stack-entry="10"]')).toHaveAttribute("aria-describedby", bubble.id);
    const opener = within(bubble).getByRole("button", { name: /auto-pass/i });
    act(() => opener.focus());
    await user.keyboard("{Enter}");
    const menu = screen.getByRole("menu");
    const item = within(menu).getAllByRole("menuitem")[0];
    act(() => item.focus());
    // Reach guard: focus is inside the portaled menu.
    expect(menu.contains(document.activeElement)).toBe(true);
    useUiStore.getState().dismissPreview();

    setGameStoreForTest({ gameState: gameStateFactory.withStack(staying).build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    // During the exit: the card is still drawn, the menu is gone, focus is on the panel.
    expect(document.querySelector('[data-stack-entry="10"]')).not.toBeNull();
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(panel).toHaveFocus();
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(document.querySelector('[data-stack-entry="10"]')).toBeNull();
    expect(panel).toHaveFocus();
  } finally {
    vi.unstubAllGlobals();
    usePreferencesStore.setState(preferences);
    useUiStore.setState(ui);
    useUiStore.getState().dismissPreview();
  }
});

// Review, 2026-12-06: the auto-pass menu acts on its ability, so it closes when the last entry
// leaves too, and its bubble fades with the panel. Only the read-only dialogs (below) stay.
it("closes the auto-pass menu when the stack empties and lets its bubble fade with the panel", async () => {
  const preferences = usePreferencesStore.getState();
  const ui = useUiStore.getState();
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  vi.stubGlobal("jest", { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    useUiStore.getState().dismissPreview();
    const last = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: 10, ability: { targets: [] }, source_name: "Source 10" } } });
    setGameStoreForTest({ gameState: gameStateFactory.withStack(last).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const bubble = screen.getByTestId("stack-callout");
    const opener = within(bubble).getByRole("button", { name: /auto-pass/i });
    act(() => opener.focus());
    await user.keyboard("{Enter}");
    const menu = screen.getByRole("menu");
    act(() => within(menu).getAllByRole("menuitem")[0].focus());
    // Reach guard: focus is inside the portaled menu.
    expect(menu.contains(document.activeElement)).toBe(true);

    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    // The panel is leaving; the menu is gone and focus with it.
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(document.activeElement).toBe(document.body);
    // Past the bubble's own 180ms fade, with the panel still leaving: the bubble has gone.
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(document.querySelector("[data-stack-callout]")).toBeNull();
  } finally {
    vi.unstubAllGlobals();
    usePreferencesStore.setState(preferences);
    useUiStore.setState(ui);
    useUiStore.getState().dismissPreview();
  }
});

// Sol, 2026-12-06 (seventh round): an ability's dialogs live in its bubble, which fades with the
// panel when the stack empties. An open one keeps the bubble, so it stays readable and closable
// through the panel's exit like the spell's dialog above (#11537), not just the bubble's fade.
// Inferno Titan's trigger "deals 3 damage divided as you choose among one, two, or three targets",
// so an opponent and two creatures make three targets, one past the bubble's inline list.
it.each(["click", "Enter", "Space"] as const)("keeps an ability bubble's targets dialog open and closable via %s through the stack's exit", async (activation) => {
  const preferences = usePreferencesStore.getState();
  const ui = useUiStore.getState();
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  vi.stubGlobal("jest", { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    const ability = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: 10, ability: { targets: [] }, source_name: "Inferno Titan" } } });
    setGameStoreForTest({ gameState: gameStateFactory.withStack(ability).params({ derived: {
      stack_entry_details: {
        "10": {
          source_name: "Inferno Titan", kind_label: "Triggered", controller: 0,
          targets: [
            { target: { Player: 1 }, label: "Opponent" },
            { target: { Object: 90 }, label: "Target creature" },
            { target: { Object: 91 }, label: "Target creature" },
          ],
        },
      },
    } }).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const bubble = screen.getByTestId("stack-callout");
    const opener = within(bubble).getByRole("button", { name: "+1 more" });
    act(() => opener.focus());
    await user.keyboard("{Enter}");
    const dialog = screen.getByRole("dialog", { name: "All targets" });
    expect(dialog).toHaveFocus();

    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    // Past the bubble's own 180ms fade, with the panel still leaving.
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(screen.getByTestId("stack-panel").closest("[inert]")).not.toBeNull();
    expect(dialog).toBeInTheDocument();
    expect(dialog.closest("[inert]")).toBeNull();
    const close = within(dialog).getByRole("button", { name: "Close" });
    if (activation === "click") {
      await user.click(close);
    } else {
      act(() => close.focus());
      await user.keyboard(activation === "Enter" ? "{Enter}" : " ");
    }
    expect(screen.queryByRole("dialog", { name: "All targets" })).not.toBeInTheDocument();
    // The control closed it; the exit's end did not unmount it for us.
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    // Focus as on main: its own trigger cannot take it (closing lets the bubble fade, and a fading
    // bubble is inert, as the spell's trigger in the inert panel is), so focus just leaves.
    expect(screen.queryByTestId("stack-callout")).toBeNull();
    expect(opener.closest("[inert]")).not.toBeNull();
    expect(document.activeElement).toBe(document.body);
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(screen.queryByTestId("stack-panel")).not.toBeInTheDocument();
    expect(document.querySelector("[data-stack-callout]")).toBeNull();
    // With the stack gone, focus is nowhere in particular, as on main.
    expect(document.activeElement).toBe(document.body);
  } finally {
    vi.unstubAllGlobals();
    usePreferencesStore.setState(preferences);
    useUiStore.setState(ui);
  }
});

// Left open, it goes when the panel's exit ends, not before.
it("keeps an ability bubble's open targets dialog until the stack's exit ends", async () => {
  const preferences = usePreferencesStore.getState();
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  vi.stubGlobal("jest", { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    const ability = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: 10, ability: { targets: [] }, source_name: "Inferno Titan" } } });
    setGameStoreForTest({ gameState: gameStateFactory.withStack(ability).params({ derived: {
      stack_entry_details: {
        "10": {
          source_name: "Inferno Titan", kind_label: "Triggered", controller: 0,
          targets: [
            { target: { Player: 1 }, label: "Opponent" },
            { target: { Object: 90 }, label: "Target creature" },
            { target: { Object: 91 }, label: "Target creature" },
          ],
        },
      },
    } }).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    act(() => within(screen.getByTestId("stack-callout")).getByRole("button", { name: "+1 more" }).focus());
    await user.keyboard("{Enter}");
    expect(screen.getByRole("dialog", { name: "All targets" })).toHaveFocus();
    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "All targets" })).toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(screen.queryByTestId("stack-panel")).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "All targets" })).not.toBeInTheDocument();
    expect(document.querySelector("[data-stack-callout]")).toBeNull();
    expect(document.activeElement).toBe(document.body);
  } finally {
    vi.unstubAllGlobals();
    usePreferencesStore.setState(preferences);
  }
});

// Sol, 2026-12-06 (eighth round): a bubble that leaves while one of its menus is open (the
// keyboard moved on to another entry) takes the menu with it, and the menu never reports its
// close. Its entry stays, and must not go on counting a menu as open: Escape still shuts its
// bubble, and the stack emptying lets that bubble fade rather than holding it whole.
describe("an ability bubble that leaves with its menu open, its entry staying", () => {
  const build = (id: number) => buildStackEntry({ id, source_id: id, controller: 0,
    kind: { type: "TriggeredAbility", data: { source_id: id, ability: { targets: [] }, source_name: `Source ${id}` } } });
  const a = build(10);
  const b = build(11);
  const card = (id: number) => document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`)!;
  const bubbleOf = (id: number) => {
    const describedBy = card(id).getAttribute("aria-describedby");
    return describedBy ? document.getElementById(describedBy) : null;
  };
  // A's auto-pass menu opened by keyboard, then the keyboard moves to B, whose bubble replaces
  // A's; then past A's bubble exit.
  const leaveAWithItsMenuOpen = async () => {
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    setGameStoreForTest({ gameState: gameStateFactory.withStack(a, b).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    act(() => card(10).focus());
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    // Reach guard: A's bubble is the one shown.
    const aBubble = bubbleOf(10);
    expect(aBubble).toHaveAttribute("data-testid", "stack-callout");
    const opener = within(aBubble!).getByRole("button", { name: /auto-pass/i });
    act(() => opener.focus());
    await user.keyboard("{Enter}");
    expect(screen.getByRole("menu")).toBeInTheDocument();
    act(() => card(11).focus());
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    // Reach guard: B's bubble shows now, A's is gone.
    expect(bubbleOf(11)).toHaveAttribute("data-testid", "stack-callout");
    expect(bubbleOf(10)).toBeNull();
    // (a) A's menu went with its bubble.
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(document.querySelectorAll("[data-stack-callout]")).toHaveLength(1);
  };

  beforeEach(() => {
    vi.stubGlobal("jest", { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
    browser.preference.matches = false;
    act(() => { for (const listener of browser.listeners) listener(); });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("lets Escape shut its bubble again when the keyboard comes back", async () => {
    await leaveAWithItsMenuOpen();
    act(() => card(10).focus());
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    // Reach guard: A's bubble is back, with no menu.
    expect(bubbleOf(10)).toHaveAttribute("data-testid", "stack-callout");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    fireEvent.keyDown(card(10), { key: "Escape" });
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    expect(bubbleOf(10)).toBeNull();
    expect(document.querySelectorAll("[data-stack-callout]")).toHaveLength(0);
  });

  it("lets its bubble fade with the panel when the stack then empties", async () => {
    await leaveAWithItsMenuOpen();
    act(() => card(10).focus());
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    const aBubble = bubbleOf(10)!;
    expect(aBubble).toHaveAttribute("data-testid", "stack-callout");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    // The panel is still leaving, and the bubble leaves with it, not held whole.
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(aBubble).toHaveAttribute("data-testid", "stack-callout-leaving");
    await act(async () => { await vi.advanceTimersByTimeAsync(60); });
    const opacity = Number(aBubble.style.opacity);
    expect(opacity).toBeGreaterThan(0);
    expect(opacity).toBeLessThan(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(screen.queryByTestId("stack-panel")).not.toBeInTheDocument();
    expect(document.querySelector("[data-stack-callout]")).toBeNull();
  });

  // Matt, third review F2: the bell is the bubble's last stop, and Tab from it once its menu
  // was open left for the next row, whose bubble replaced A's and took the menu with it.
  // A's auto-pass menu opened by keyboard alone, from the covered row's bubble.
  const openAMenuByKeyboard = async () => {
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    setGameStoreForTest({ gameState: gameStateFactory.withStack(a, b).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const tabTo = async (done: () => boolean) => {
      for (let step = 0; step < 20 && !done(); step += 1) {
        await user.tab();
        await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      }
      expect(done()).toBe(true);
    };
    await tabTo(() => document.activeElement === card(10));
    const aBubble = bubbleOf(10)!;
    expect(aBubble).toHaveAttribute("data-testid", "stack-callout");
    const bell = within(aBubble).getByRole("button", { name: /auto-pass/i });
    await tabTo(() => document.activeElement === bell);
    await user.keyboard("{Enter}");
    const menu = screen.getByRole("menu");
    return { user, aBubble, bell, menu };
  };
  const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(300); });

  // Review of Matt's F2 fix: picking an option, or Tab out of either end of the menu, left
  // focus on the page or past it, and Shift+Tab with a menu open no longer reached the card.
  it("puts focus back on the bell when an option is picked by keyboard", async () => {
    const { user, aBubble, bell } = await openAMenuByKeyboard();
    await user.tab();
    await settle();
    expect(screen.getByRole("menuitem", { name: /only this one/i })).toHaveFocus();
    await user.keyboard("{Enter}");
    await settle();
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(bubbleOf(10)).toBe(aBubble);
    expect(bell).toHaveFocus();
  });

  it("closes the menu and goes on to the next row on Tab from its last option", async () => {
    const { user, menu } = await openAMenuByKeyboard();
    const options = within(menu).getAllByRole("menuitem");
    act(() => options[options.length - 1].focus());
    await user.tab();
    await settle();
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(card(11).contains(document.activeElement)).toBe(true);
  });

  it("closes the menu onto the bell on Shift+Tab from its first option", async () => {
    const { user, bell } = await openAMenuByKeyboard();
    await user.tab();
    await settle();
    await user.tab({ shift: true });
    await settle();
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(bell).toHaveFocus();
  });

  it("still takes Shift+Tab from the bubble's first control back to the card while a menu is open", async () => {
    const { aBubble } = await openAMenuByKeyboard();
    const first = aBubble.querySelector<HTMLElement>("button, [tabindex]:not([tabindex='-1'])")!;
    act(() => first.focus());
    const event = new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true });
    act(() => { first.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
    expect(card(10).contains(document.activeElement)).toBe(true);
    expect(screen.getByRole("menu")).toBeInTheDocument();
  });

  it("lets the keyboard alone reach and pick an option of a covered row's open auto-pass menu", async () => {
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    dispatchActionMock.mockClear();
    setGameStoreForTest({ gameState: gameStateFactory.withStack(a, b).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const tabTo = async (done: () => boolean) => {
      for (let step = 0; step < 20 && !done(); step += 1) {
        await user.tab();
        await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      }
      expect(done()).toBe(true);
    };
    // Reach guard: A, drawn under B, is the covered row.
    await tabTo(() => document.activeElement === card(10));
    const aBubble = bubbleOf(10);
    expect(aBubble).toHaveAttribute("data-testid", "stack-callout");
    const bell = within(aBubble!).getByRole("button", { name: /auto-pass/i });
    await tabTo(() => document.activeElement === bell);
    await user.keyboard("{Enter}");
    const menu = screen.getByRole("menu");
    await user.tab();
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    // Tab went into A's menu, not on to B: A's bubble and its menu are both still there.
    const onlyThis = within(menu).getByRole("menuitem", { name: /only this one/i });
    expect(onlyThis).toHaveFocus();
    expect(bubbleOf(10)).toBe(aBubble);
    await user.keyboard("{Enter}");
    expect(dispatchActionMock).toHaveBeenCalledWith({
      type: "SetPriorityYield",
      data: { op: { type: "Add", data: { source_id: 10, scope: "ThisObject" } } },
    });
  });
});

// Howard, 2026-12-06: when the stack emptied, the open ability bubble (drawn in the board layer,
// outside the panel) stayed whole while the panel faded, then vanished at once.
it("fades the open ability bubble out with the panel when the stack empties", async () => {
  const preferences = usePreferencesStore.getState();
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    const ability = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: 10, ability: { targets: [] }, source_name: "Inferno Titan" } } });
    setGameStoreForTest({ gameState: gameStateFactory.withStack(ability).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    // Reach guard: the bubble is open and whole.
    const bubble = screen.getByTestId("stack-callout");
    expect(Number(bubble.style.opacity || 1)).toBe(1);
    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    // The panel is still leaving, and the bubble leaves with it.
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(screen.queryByTestId("stack-callout")).toBeNull();
    expect(bubble).toHaveAttribute("data-testid", "stack-callout-leaving");
    await act(async () => { await vi.advanceTimersByTimeAsync(60); });
    // Part way through its fade.
    const opacity = Number(bubble.style.opacity);
    expect(opacity).toBeGreaterThan(0);
    expect(opacity).toBeLessThan(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    expect(screen.queryByTestId("stack-panel")).not.toBeInTheDocument();
    expect(document.querySelector("[data-stack-callout]")).toBeNull();
  } finally {
    usePreferencesStore.setState(preferences);
  }
});

// Sol, 2026-12-06 (fifth round): a hold begun before the stack empties opens nothing once the
// panel is leaving, though the card's own presence never sees the panel's exit.
it("opens no preview from a hold that began before the stack emptied", async () => {
  const preferences = usePreferencesStore.getState();
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    useUiStore.getState().dismissPreview();
    const entry = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
    setGameStoreForTest({ gameState: gameStateFactory.withStack(entry).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const card = document.querySelector<HTMLElement>('[data-stack-entry="10"]')!;
    fireEvent.pointerDown(card, { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
    await act(async () => { await vi.advanceTimersByTimeAsync(200); });
    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(350); });
    // Past the hold's deadline, with the panel still leaving.
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().previewSticky).toBe(false);
  } finally {
    usePreferencesStore.setState(preferences);
    useUiStore.getState().dismissPreview();
  }
});

// Sol, 2026-12-06 (third round): the final entry leaves with the panel. The sticky preview its
// long press opened closes once the panel is gone.
it("closes the final entry's sticky preview when the stack empties", async () => {
  const preferences = usePreferencesStore.getState();
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    useUiStore.getState().dismissPreview();
    const entry = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
    setGameStoreForTest({ gameState: gameStateFactory.withStack(entry).build() });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    const card = document.querySelector<HTMLElement>('[data-stack-entry="10"]')!;
    fireEvent.pointerDown(card, { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    fireEvent.pointerUp(card, { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
    expect(useUiStore.getState().inspectedObjectId).toBe(10);
    expect(useUiStore.getState().previewSticky).toBe(true);
    setGameStoreForTest({ gameState: gameStateFactory.withStack().build() });
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    expect(screen.queryByTestId("stack-panel")).not.toBeInTheDocument();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().previewSticky).toBe(false);
  } finally {
    usePreferencesStore.setState(preferences);
    useUiStore.getState().dismissPreview();
  }
});
