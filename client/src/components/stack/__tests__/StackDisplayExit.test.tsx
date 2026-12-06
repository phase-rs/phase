import type { ReactNode } from "react";
import { act } from "react";
import { afterAll, afterEach, expect, it, vi } from "vitest";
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
            { target: { Player: 0 }, label: "You" },
            { target: { Player: 1 }, label: "Opponent" },
            { target: { Object: 90 }, label: "Target creature" },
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

// Howard, 2026-12-06: when the stack emptied, the open ability bubble (drawn in the board layer,
// outside the panel) stayed whole while the panel faded, then vanished at once.
it("fades the open ability bubble out with the panel when the stack empties", async () => {
  const preferences = usePreferencesStore.getState();
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  try {
    const ability = buildStackEntry({ id: 10, source_id: 10, controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: 10, ability: { targets: [] }, source_name: "Genemorph Imago" } } });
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
