import { act, type CSSProperties, type ReactNode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { cleanup, render, renderHook, screen } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { useDraggableWidget, type DraggableWidgetProps, type WidgetOffsetBounds } from "../../../hooks/useDraggableWidget.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useTargetingPromptStore } from "../../../stores/targetingPromptStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import type { StackEntry } from "../../../adapter/types.ts";

// Isolate panel geometry from card rendering and animation clocks. The real
// offset consumer still receives StackDisplay's bounds; no test-side clamp.
let drag: DraggableWidgetProps;
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: function Widget({ children, style, offsetBounds }: {
    children: ReactNode; style: CSSProperties; offsetBounds?: WidgetOffsetBounds;
  }) {
    drag = useDraggableWidget({ kind: "widget", key: "stackPanel" }, offsetBounds);
    return <div ref={drag.ref} data-flex-zone="stackPanel" style={style}>{children}</div>;
  },
}));
vi.mock("../StackTargetArcs.tsx", () => ({ StackTargetArcs: () => null }));
vi.mock("../StackEntry.tsx", () => ({
  StackEntry: ({ entry, cardSize, style }: {
    entry: StackEntry; cardSize: { width: number; height: number }; style: CSSProperties;
  }) => <div data-stack-entry={entry.id} data-kind={entry.kind.type} style={{ ...style, ...cardSize }} />,
}));

const originalViewport = { width: window.innerWidth, height: window.innerHeight };
let boardRect: DOMRect;
let safe: number;
let reserveRail: number;
let prompt: boolean;

function viewport(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
}

// Happy DOM does not resolve CSS calc/env/max-width or containing blocks.
// Supply only those browser measurements, never StackDisplay's fit arithmetic.
function cssAnchor(widget: HTMLElement) {
  const dock = usePreferencesStore.getState().stackDockSide;
  const inset = window.innerWidth < 640 ? 12 : window.innerWidth < 1024 ? 28 : window.innerWidth < 1440 ? 56 : 112;
  const right = safe + inset + reserveRail;
  const width = Math.min(Number.parseFloat(widget.style.width), boardRect.width - safe * 2 - inset - (dock === "right" ? reserveRail : 0));
  const left = dock === "left" ? safe + inset : boardRect.width - right - width;
  return { left, right, width };
}

function measurePanel() {
  const panel = screen.getByTestId("stack-panel");
  const widget = panel.closest<HTMLElement>('[data-flex-zone="stackPanel"]')!;
  const { left } = cssAnchor(widget);
  return {
    left: left + drag.x.get(), top: Number.parseFloat(widget.style.top) + drag.y.get(),
    width: Number.parseFloat(panel.style.width), height: Number.parseFloat(panel.style.height),
  };
}

function resize(width: number, height: number, log: boolean) {
  viewport(width, height);
  // Include a nonzero containing-block origin, not just viewport-sized boards.
  const x = safe === 0 ? 0 : 8;
  const y = safe === 0 ? 0 : 24;
  boardRect = new DOMRect(x, y, width - x - (log && width >= 1024 ? 320 : 0), (log && width < 1024 ? height / 2 : height) - y);
  reserveRail = width >= 1024 ? 112 : 0;
  useTargetingPromptStore.setState(prompt ? { topPx: y + 4, bottomPx: y + 88 } : { topPx: 0, bottomPx: 0 });
  window.dispatchEvent(new Event("resize"));
}

beforeEach(() => {
  useGameStore.getState().reset();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  useTargetingPromptStore.setState(useTargetingPromptStore.getInitialState());
  useUiStore.setState(useUiStore.getInitialState());
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const originalRect = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.dataset.testid === "geometry-board") return boardRect;
    if (this.dataset.flexZone === "actionRail") return new DOMRect(boardRect.right - 180, boardRect.bottom - 90, 168, 78);
    if (this.hasAttribute("data-game-menu-anchor")) return new DOMRect(boardRect.left + 4, boardRect.top + 4, 100, 52);
    if (this.dataset.flexZone === "stackPanel") {
      const { left, width } = cssAnchor(this);
      return new DOMRect(boardRect.left + left + drag.x.get(), boardRect.top + Number.parseFloat(this.style.top) + drag.y.get(), width, 0);
    }
    return originalRect.call(this);
  });
  const originalStyle = window.getComputedStyle.bind(window);
  vi.spyOn(window, "getComputedStyle").mockImplementation((element) => {
    const style = originalStyle(element);
    if (!(element instanceof HTMLElement) || element.dataset.flexZone !== "stackPanel") return style;
    const { left, right } = cssAnchor(element);
    return new Proxy(style, { get(target, property) {
      if (property === "left") return usePreferencesStore.getState().stackDockSide === "left" ? `${left}px` : "auto";
      if (property === "right") return usePreferencesStore.getState().stackDockSide === "right" ? `${right}px` : "auto";
      if (property === "getPropertyValue") return (name: string) => name.startsWith("--stack-safe-") ? `${safe}px` : target.getPropertyValue(name);
      const value: unknown = Reflect.get(target, property, target);
      return typeof value === "function" ? value.bind(target) : value;
    } });
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  useGameStore.getState().reset();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  useTargetingPromptStore.setState(useTargetingPromptStore.getInitialState());
  useUiStore.setState(useUiStore.getInitialState());
  viewport(originalViewport.width, originalViewport.height);
});

const cases = (["left", "right"] as const).flatMap((dock) =>
  [0.5, 1, 1.5, 2].flatMap((scale) =>
    [320, 390, 640, 768, 900, 1024, 1440, 1700].flatMap((width, index) =>
      [false, true].flatMap((log) => [0, 16].map((inset) => ({
        dock, scale, width, log, inset,
        // Pairwise mix/prompt coverage; the fit matrix itself is Cartesian.
        mix: index % 3, prompt: index % 2 === 0,
      }))))));

it.each(cases)("fits the shared rectangle: $dock $scale× $width log=$log safe=$inset", ({ dock, scale, width, log, inset, mix, prompt: showPrompt }) => {
  safe = inset;
  prompt = showPrompt;
  resize(width, 1000, log);
  usePreferencesStore.setState((state) => ({ stackDockSide: dock, flexLayout: {
    ...state.flexLayout, scales: { ...state.flexLayout.scales, stack: scale },
  } }));
  const entries = [0, 1, 2].map((index) => buildStackEntry({
    id: 100 + index, source_id: 0, controller: 0,
    kind: mix === 2 || (mix === 1 && index === 0)
      ? { type: "Spell", data: { card_id: 1 } }
      : { type: "TriggeredAbility", data: { source_id: 0, source_name: "Trigger", ability: { targets: [] } } },
  }));
  setGameStoreForTest({ gameState: gameStateFactory.withPlayers(0, 1).withStack(...entries).build() });
  render(<div className="contain-paint" data-testid="geometry-board">
    <div data-game-menu-anchor />
    <StackDisplay effectiveMultiplayerBoardLayout="focused" />
    <div data-flex-zone="actionRail" />
  </div>);

  for (const sign of [-1, 1]) {
    const saved = { dx: sign * 60, dy: sign * 80 };
    act(() => usePreferencesStore.getState().setFlexWidgetOffset("stackPanel", saved));
    // A real translated wrapper notifies the measurement observer through its
    // style. This CSS-less wrapper requests that same measurement via resize.
    act(() => window.dispatchEvent(new Event("resize")));
    const panel = measurePanel();
    expect(panel.left).toBeGreaterThanOrEqual(safe - 0.05);
    expect(panel.left + panel.width).toBeLessThanOrEqual(boardRect.width - safe + 0.05);
    expect(panel.top).toBeGreaterThanOrEqual(Math.max(12, safe) - 0.05);
    expect(panel.top + panel.height).toBeLessThanOrEqual(boardRect.height - Math.max(12, safe) + 0.05);
    expect(panel.height).toBeGreaterThanOrEqual(46);
    if (prompt) {
      expect(panel.top >= 96 - 0.05 || panel.top + 44 + 8 <= 4 + 0.05).toBe(true);
    }
    // The menu is above the stack's paint layer and must not cover its header.
    if (panel.left < 104 && panel.left + panel.width > 4) expect(panel.top).toBeGreaterThanOrEqual(64 - 0.05);
    const rows = [...document.querySelectorAll<HTMLElement>("[data-stack-entry]")];
    for (const [index, row] of rows.entries()) {
      const top = Number.parseFloat(row.style.top);
      const height = Number.parseFloat(row.style.height);
      const right = Number.parseFloat(row.style.left) + Number.parseFloat(row.style.width);
      const railWidth = mix === 2 ? 0 : 48;
      const padding = width < 768 ? 12 : 16;
      expect(right + railWidth + padding * 2 + 2).toBeLessThanOrEqual(panel.width + 0.05);
      if (index === rows.length - 1) continue;
      const nextTop = Number.parseFloat(rows[index + 1].style.top);
      // The actual parent-produced fan must expose the whole 44px name tag
      // and, for outgoing abilities, all three rail controls plus gutters.
      expect(nextTop - top).toBeGreaterThanOrEqual(Math.max(26, height * 0.105) + 44 + 2);
      if (row.dataset.kind !== "Spell") expect(nextTop - top).toBeGreaterThanOrEqual(144);
    }
    const last = rows[rows.length - 1];
    const fullHeight = Number.parseFloat(last.style.top) + Number.parseFloat(last.style.height)
      + (width < 768 ? 10 : 14) * 2 + 44;
    const scroller = screen.getByTestId("stack-pile-scroller");
    expect(scroller).toHaveClass(fullHeight - panel.height > 0.5 ? "overflow-y-auto" : "overflow-hidden");
    if (fullHeight - panel.height > 0.5) expect(scroller).toHaveClass("touch-pan-y");
    expect(usePreferencesStore.getState().flexLayout.widgets.stackPanel).toEqual(saved);

    // Grow back for both signs. A viewport recovery that rewrites preferences,
    // or a bound computed from the shrunken rather than fitted rectangle, fails.
    act(() => resize(1700, 1600, log));
    expect({ dx: drag.x.get(), dy: drag.y.get() }).toEqual(saved);
    expect(usePreferencesStore.getState().flexLayout.widgets.stackPanel).toEqual(saved);
    act(() => resize(width, 1000, log));
  }
});

it("preserves a live gesture across bounds and preference changes, fits release, then resumes idle preferences", () => {
  useUiStore.setState({ flexEditMode: true });
  usePreferencesStore.getState().setFlexWidgetOffset("stackPanel", { dx: 0, dy: 0 });
  const limits = { left: -28, right: 500, top: -200, bottom: 300 };
  const { result, rerender } = renderHook(
    ({ bounds }) => useDraggableWidget({ kind: "widget", key: "stackPanel" }, bounds),
    { initialProps: { bounds: limits } },
  );
  const offset = () => ({ dx: result.current.x.get(), dy: result.current.y.get() });
  act(() => {
    result.current.onDragStart();
    result.current.x.set(80);
    result.current.y.set(-100);
  });
  // A menu crossing changes a bound during the gesture. Assert the production
  // motion values immediately: Framer's next frame can hide saved-offset replay.
  rerender({ bounds: { ...limits, top: -244 } });
  expect(offset()).toEqual({ dx: 80, dy: -100 });
  act(() => usePreferencesStore.getState().setFlexWidgetOffset("stackPanel", { dx: 60, dy: 80 }));
  expect(offset()).toEqual({ dx: 80, dy: -100 });
  rerender({ bounds: { ...limits, top: -90 } });
  expect(offset()).toEqual({ dx: 80, dy: -100 });
  act(() => result.current.onDragEnd());
  expect(offset()).toEqual({ dx: 80, dy: -90 });
  expect(usePreferencesStore.getState().flexLayout.widgets.stackPanel).toEqual({ dx: 80, dy: -90 });
  act(() => usePreferencesStore.getState().setFlexWidgetOffset("stackPanel", { dx: 60, dy: 80 }));
  expect(offset()).toEqual({ dx: 60, dy: 80 });
});
