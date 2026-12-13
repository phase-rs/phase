import { act, type CSSProperties, type ReactNode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { cleanup, render, renderHook, screen } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { getStackCardSize } from "../../board/boardSizing.ts";
import { useDraggableWidget, type DraggableTarget, type DraggableWidgetProps, type PanInfo, type WidgetOffsetBounds } from "../../../hooks/useDraggableWidget.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useTargetingPromptStore } from "../../../stores/targetingPromptStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import type { StackEntry } from "../../../adapter/types.ts";

function panInfo(x: number, y: number): PanInfo {
  return {
    offset: { x, y }, point: { x, y },
    delta: { x: 0, y: 0 }, velocity: { x: 0, y: 0 },
  };
}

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

it("leaves a touch-sized scrollable card body in a minimum-height dock", () => {
  safe = 0;
  prompt = false;
  resize(568, 320, true);
  boardRect = new DOMRect(368, 0, 200, 98);
  setGameStoreForTest({ gameState: gameStateFactory.withPlayers(0, 1).withStack(buildStackEntry()).build() });
  render(
    <div data-stack-dock="" data-testid="geometry-board">
      <StackDisplay effectiveMultiplayerBoardLayout="focused" onDockWidth={vi.fn()} />
    </div>,
  );
  expect(measurePanel().height - 44 - 2).toBeGreaterThanOrEqual(44);
  expect(screen.getByTestId("stack-pile-scroller")).toHaveClass("overflow-y-auto");
});

const cases = (["left", "right"] as const).flatMap((dock) =>
  [0.5, 1, 1.5, 2].flatMap((scale) =>
    // Phones, iPad widths in both orientations (744, 768, 820, 1024, 1180, 1366) and desktops.
    [320, 390, 640, 744, 768, 820, 900, 1024, 1180, 1366, 1440, 1700].flatMap((width, index) =>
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
      // No side rail: an ability's text and controls sit in a callout beside the panel.
      const padding = width < 768 ? 12 : 16;
      expect(right + padding * 2 + 2).toBeLessThanOrEqual(panel.width + 0.05);
      if (index === rows.length - 1) continue;
      const nextTop = Number.parseFloat(rows[index + 1].style.top);
      // The parent-produced fan exposes the visible name pill (18px up to the
      // desktop scale-1 card, growing with the card above that) and its 44px-or-larger transparent
      // hit box, and a covered spell gets no more than that.
      // Name text: 3.6% of the card's height, 11px to 17px.
      const fontPx = Math.min(17, Math.max(11, Math.round(height * 0.036)));
      const pillHeight = Math.max(18, Math.round(1.6 * fontPx));
      const hitHeight = Math.max(44, pillHeight);
      // The pill starts below the title text and below the printed title bar (about 12% of the card's height).
      const tagTop = Math.max(9 + Math.ceil((fontPx + 1) * 1.25) + 1, Math.ceil(height * 0.125) + 1);
      const pillStep = Math.ceil(Math.max(tagTop + pillHeight + 4, hitHeight + 4));
      // Every covered row, spell or ability, shows its name strip and no more, so its art stays the card's.
      expect(nextTop - top).toBe(pillStep);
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

it("steps every row by the name strip alone, whatever kind sits above it, at each card height from 156px to 210px", () => {
  safe = 0;
  prompt = false;
  const steps = new Map<number, number>();
  // Aim the stack scale at each card height from 156px to 210px: the overlap (card height
  // beyond the 144px step) passes 16px, the pill's 25px top at 169px, and its 26px clamp.
  for (let target = 156; target <= 210; target += 1) {
    const scale = target / getStackCardSize(3).height;
    resize(1440, 1000, false);
    usePreferencesStore.setState((state) => ({ stackDockSide: "right", flexLayout: {
      ...state.flexLayout, scales: { ...state.flexLayout.scales, stack: scale },
    } }));
    // An ability, then a spell, then a successor spell below it.
    const entries = [
      buildStackEntry({ id: 100, source_id: 0, controller: 0, kind: { type: "TriggeredAbility", data: { source_id: 0, source_name: "Trigger", ability: { targets: [] } } } }),
      buildStackEntry({ id: 101, source_id: 0, controller: 0, kind: { type: "Spell", data: { card_id: 1 } } }),
      buildStackEntry({ id: 102, source_id: 0, controller: 0, kind: { type: "Spell", data: { card_id: 2 } } }),
    ];
    setGameStoreForTest({ gameState: gameStateFactory.withPlayers(0, 1).withStack(...entries).build() });
    render(<div className="contain-paint" data-testid="geometry-board">
      <div data-game-menu-anchor />
      <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      <div data-flex-zone="actionRail" />
    </div>);
    const rows = [...document.querySelectorAll<HTMLElement>("[data-stack-entry]")];
    expect(rows.map((row) => row.dataset.kind)).toEqual(["TriggeredAbility", "Spell", "Spell"]);
    const height = Number.parseFloat(rows[1].style.height);
    const abilityStep = Number.parseFloat(rows[1].style.top) - Number.parseFloat(rows[0].style.top);
    const step = Number.parseFloat(rows[2].style.top) - Number.parseFloat(rows[1].style.top);
    const fontPx = Math.min(17, Math.max(11, Math.round(height * 0.036)));
    const pillHeight = Math.max(18, Math.round(1.6 * fontPx));
    const hitHeight = Math.max(44, pillHeight);
    const tagTop = Math.max(9 + Math.ceil((fontPx + 1) * 1.25) + 1, Math.ceil(height * 0.125) + 1);
    const pillStep = Math.ceil(Math.max(tagTop + pillHeight + 4, hitHeight + 4));
    // The ability above no longer takes a tall row, and the spell under it needs no extra room.
    expect(abilityStep).toBe(pillStep);
    expect(step).toBe(pillStep);
    steps.set(height, step);
    cleanup();
  }
  // At 170px the pill (25px down, 18px tall, 4px clear: 47) fits inside the 44px hit strip's 48px step.
  expect(steps.get(170)).toBe(48);
  // Every aimed height was rendered, so the cases between the pill's top and the clamp ran.
  expect([...steps.keys()].sort((a, b) => a - b)).toEqual(Array.from({ length: 55 }, (_, index) => 156 + index));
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
    result.current.onDragStart(new MouseEvent("mousedown"), panInfo(0, 0));
    result.current.x.set(80);
    result.current.y.set(-100);
    result.current.onDrag!(new MouseEvent("mousemove"), panInfo(80, -100));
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

it("preserves screen position across both anchor axes, moves from the original grab, and fits the current drop", () => {
  useUiStore.setState({ flexEditMode: true });
  usePreferencesStore.getState().setFlexWidgetOffset("stackPanel", { dx: 60, dy: 80 });
  const anchor = { x: 100, y: 200 };
  const rendered = { dx: 60, dy: 80 };
  const node = document.createElement("div");
  node.style.transform = "matrix(1, 0, 0, 1, 60, 80)";
  // Supply only browser geometry: rendered transform may lag live motion values.
  vi.stubGlobal("DOMMatrixReadOnly", class {
    e = rendered.dx;
    f = rendered.dy;
  });
  vi.spyOn(node, "getBoundingClientRect").mockImplementation(() =>
    new DOMRect(anchor.x + rendered.dx, anchor.y + rendered.dy, 200, 228));
  const limits = { left: -200, right: 400, top: -200, bottom: 400 };
  const { result, rerender } = renderHook(
    ({ bounds }) => useDraggableWidget({ kind: "widget", key: "stackPanel" }, bounds),
    { initialProps: { bounds: limits } },
  );
  result.current.ref.current = node;
  const position = () => ({ x: anchor.x + result.current.x.get(), y: anchor.y + result.current.y.get() });
  const pointer = (dx: number, dy: number) => act(() => {
    // Framer writes its original, uncompensated translation before onDrag.
    rendered.dx = 60 + dx;
    rendered.dy = 80 + dy;
    result.current.x.set(rendered.dx);
    result.current.y.set(rendered.dy);
    result.current.onDrag!(new MouseEvent("mousemove"), panInfo(dx, dy));
  });
  act(() => {
    // Production ordering: first raw move/render, queued start, queued onDrag.
    rendered.dx = 68;
    result.current.x.set(68);
    result.current.onDragStart(new MouseEvent("mousemove"), panInfo(8, 0));
    result.current.onDrag!(new MouseEvent("mousemove"), panInfo(8, 0));
  });
  pointer(80, -20);
  expect(position()).toEqual({ x: 240, y: 260 });
  anchor.x += 40;
  anchor.y -= 30;
  // Same bounds: compensation must not depend on a translation-limit change.
  rerender({ bounds: limits });
  expect(position()).toEqual({ x: 240, y: 260 });
  pointer(80, -20);
  expect(position()).toEqual({ x: 240, y: 260 });
  pointer(96, -8);
  expect(position()).toEqual({ x: 256, y: 272 });
  rerender({ bounds: { ...limits, right: 110, bottom: 96 } });
  pointer(96, -8);
  expect(position()).toEqual({ x: 256, y: 272 });
  expect(usePreferencesStore.getState().flexLayout.widgets.stackPanel).toEqual({ dx: 60, dy: 80 });
  act(() => result.current.onDragEnd());
  expect(position()).toEqual({ x: 250, y: 266 });
  expect(usePreferencesStore.getState().flexLayout.widgets.stackPanel).toEqual({ dx: 110, dy: 96 });
  act(() => usePreferencesStore.getState().setFlexWidgetOffset("stackPanel", { dx: 60, dy: 80 }));
  expect(position()).toEqual({ x: 200, y: 250 });
});

it("reprojects a held rail on rotation, including later samples using the old constraints", () => {
  useUiStore.setState({ flexEditMode: true });
  const saved = { dx: 0, dy: -60 };
  usePreferencesStore.getState().setFlexWidgetOffset("actionRail", saved);
  const { result, rerender } = renderHook(
    (top: number) => useDraggableWidget({ kind: "widget", key: "actionRail" }, { left: 0, right: 0, top, bottom: 0 }),
    { initialProps: -240 },
  );
  act(() => {
    result.current.onDragStart(new MouseEvent("mousedown"), panInfo(0, 0));
    result.current.y.set(-200);
  });
  expect(result.current.y.get()).toBe(-200);
  rerender(-100);
  expect(result.current.y.get()).toBe(-100);
  rerender(0);
  expect(result.current.y.get()).toBe(0);
  act(() => result.current.y.set(-181));
  expect(result.current.y.get()).toBe(0);
  expect(usePreferencesStore.getState().flexLayout.widgets.actionRail).toEqual(saved);
  act(() => result.current.onDragEnd());
  expect(usePreferencesStore.getState().flexLayout.widgets.actionRail).toEqual({ dx: 0, dy: 0 });
});

it("projects the rail into the reserved runway before drag and persists only legal drops", () => {
  useUiStore.setState({ flexEditMode: true });
  usePreferencesStore.getState().setFlexWidgetOffset("actionRail", { dx: -230, dy: -400 });
  const bounds = { left: 0, right: 0, top: -120, bottom: 0 };
  const { result } = renderHook(() => useDraggableWidget({ kind: "widget", key: "actionRail" }, bounds));
  expect(result.current.dragConstraints).toEqual(bounds);
  expect([result.current.x.get(), result.current.y.get()]).toEqual([0, -120]);
  expect(usePreferencesStore.getState().flexLayout.widgets.actionRail).toEqual({ dx: -230, dy: -400 });
  act(() => {
    result.current.onDragStart(new MouseEvent("mousedown"), panInfo(0, 0));
    result.current.x.set(-200);
    result.current.y.set(-65);
    result.current.onDragEnd();
  });
  expect(usePreferencesStore.getState().flexLayout.widgets.actionRail).toEqual({ dx: 0, dy: -65 });
});

it.each([
  { kind: "opponentHud", tableSize: "multiplayer" },
  { kind: "opponentHud", tableSize: "oneVsOne" },
  { kind: "widget", key: "playerHud" },
  { kind: "widget", key: "opponentPiles" },
  { kind: "widget", key: "playerPiles" },
] satisfies DraggableTarget[])("retains unbounded drag/persistence for $kind $key $tableSize", (target) => {
  useUiStore.setState({ flexEditMode: true });
  const store = usePreferencesStore.getState();
  const save = (offset: { dx: number; dy: number }) => target.kind === "widget"
    ? store.setFlexWidgetOffset(target.key, offset)
    : store.setFlexOpponentHudOffset(target.tableSize, offset);
  save({ dx: 60, dy: 80 });
  const { result } = renderHook(() => useDraggableWidget(target));
  act(() => {
    result.current.onDragStart(new MouseEvent("mousedown"), panInfo(0, 0));
    result.current.x.set(83.4);
    result.current.y.set(-90.6);
    save({ dx: 20, dy: 30 });
  });
  expect({ dx: result.current.x.get(), dy: result.current.y.get() }).toEqual({ dx: 83.4, dy: -90.6 });
  act(() => result.current.onDragEnd());
  const layout = usePreferencesStore.getState().flexLayout;
  expect(target.kind === "widget" ? layout.widgets[target.key] : layout.opponentHudByTableSize[target.tableSize])
    .toEqual({ dx: 83, dy: -91 });
  act(() => {
    result.current.onDragStart(new MouseEvent("mousedown"), panInfo(0, 0));
    result.current.x.set(10);
    result.current.y.set(-10);
  });
  act(() => result.current.onDragEnd());
  expect({ dx: result.current.x.get(), dy: result.current.y.get() }).toEqual({ dx: 0, dy: 0 });
});
