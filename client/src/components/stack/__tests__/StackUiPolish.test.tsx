import { act, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { StackEntry } from "../StackEntry.tsx";
import { stackNameTagFontPx, stackNameTitleFontPx } from "../stackLayout.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import type { StackEntryDisplay } from "../../../adapter/types.ts";
import { buildStackEntry, buildTargetSelectionProgress, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

const { dispatchActionMock } = vi.hoisted(() => ({ dispatchActionMock: vi.fn() }));
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));

const cardSize = { width: 112, height: 156 };
const entry = buildStackEntry({
  id: 50, source_id: 1050, controller: 0,
  kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
});
// Display-projection fixtures, not a claim to generate these targets in a game.
const details: StackEntryDisplay = {
  source_name: "Fireball", kind_label: "Spell", controller: 1,
  targets: [
    { target: { Player: 0 }, label: "You" },
    { target: { Player: 1 }, label: "Opponent" },
    { target: { Object: 90 }, label: "Grizzly Bears" },
    { target: { Object: 91 }, label: "Serra Angel" },
  ],
};

let preferences = usePreferencesStore.getState();
let multiplayer = useMultiplayerStore.getState();
let ui = useUiStore.getState();
let persisted: string | null;
const viewport = { width: window.innerWidth, height: window.innerHeight };

beforeEach(() => {
  preferences = usePreferencesStore.getState();
  multiplayer = useMultiplayerStore.getState();
  ui = useUiStore.getState();
  persisted = localStorage.getItem("phase-preferences");
  usePreferencesStore.setState({ ...usePreferencesStore.getInitialState(), language: "en" });
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, playerNames: new Map() });
  useUiStore.setState(useUiStore.getInitialState());
  useGameStore.getState().reset();
  dispatchActionMock.mockClear();
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  usePreferencesStore.setState(preferences);
  useMultiplayerStore.setState(multiplayer);
  useUiStore.setState(ui);
  if (persisted === null) localStorage.removeItem("phase-preferences");
  else localStorage.setItem("phase-preferences", persisted);
  Object.defineProperty(window, "innerWidth", { configurable: true, value: viewport.width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: viewport.height });
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function mountEntry(rowDetails = details) {
  setGameStoreForTest({
    gameMode: "ai",
    gameState: gameStateFactory.withStack(entry).targetSelection({
      selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: entry.id }] }),
    }).build(),
  });
  render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={rowDetails} />);
  return screen.getByRole("group", { name: "Fireball" });
}

function seedPanel() {
  const entries = [10, 11, 12].map((id) => buildStackEntry({
    id, source_id: id + 1000, controller: 0,
    kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
  }));
  const state = gameStateFactory.withStack(...entries).params({ derived: {
    stack_display_groups: [
      { representative: 10, count: 2, member_ids: [10, 11] },
      { representative: 12, count: 1, member_ids: [12] },
    ],
    stack_entry_details: {
      "10": { source_name: "Opt", kind_label: "Spell", controller: 0 },
      "11": { source_name: "Opt", kind_label: "Spell", controller: 0 },
      "12": { source_name: "Shock", kind_label: "Spell", controller: 1 },
    },
  } }).build();
  setGameStoreForTest({ gameState: state });
  usePreferencesStore.setState({ showOwnerPrintings: false });
  return state;
}

describe("stack target overflow", () => {
  it("draws the overflow control as a 10px chip inside its 44px hit area", () => {
    mountEntry();
    const more = screen.getByRole("button", { name: "+2 more" });
    // The button is the transparent 44px target; the visible control is the chip.
    expect(more).toHaveClass("h-11", "w-11", "bg-transparent");
    expect(more.className).not.toContain("ring-");
    const chip = within(more).getByTestId("stack-targets-chip");
    expect(chip).toHaveClass("text-[10px]", "min-h-5", "rounded");
    expect(chip.className).not.toContain("text-[8px]");
  });
  it("opens all engine-provided targets without selecting the eligible entry, and restores focus", () => {
    const row = mountEntry();
    // Positive reach control: this is a selectable entry, not an inert fixture.
    fireEvent.click(row);
    expect(dispatchActionMock).toHaveBeenCalledWith({ type: "ChooseTarget", data: { target: { Object: 50 } } });
    dispatchActionMock.mockClear();
    expect(screen.getByText("→ You")).toBeInTheDocument();
    expect(screen.getByText("→ Opponent")).toBeInTheDocument();
    expect(screen.queryByText("→ Grizzly Bears")).not.toBeInTheDocument();
    const more = screen.getByRole("button", { name: "+2 more" });
    fireEvent.pointerDown(more, { pointerType: "touch" });
    fireEvent.click(more);
    const dialog = screen.getByRole("dialog", { name: "All targets" });
    for (const target of details.targets ?? []) {
      expect(within(dialog).getByText(`→ ${target.label}`)).toBeInTheDocument();
    }
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(more).toHaveFocus();
    fireEvent.click(more);
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("has no target dialog without targets", () => {
    mountEntry({ ...details, targets: [] });
    expect(screen.queryByRole("button", { name: "All targets" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /more/ })).not.toBeInTheDocument();
  });

});

describe("stack keyboard and name controls", () => {
  it.each(["Enter", " ", "Spacebar"])("uses the click target identity for %j", (key) => {
    const row = mountEntry();
    expect(row).toHaveAttribute("tabindex", "0");
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    fireEvent(row, event);
    expect(event.defaultPrevented).toBe(true);
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith({ type: "ChooseTarget", data: { target: { Object: 50 } } });
  });

  it("previews on focus, retains it within the entry, and clears it on leaving", () => {
    setGameStoreForTest({ gameState: gameStateFactory.withStack(entry).build() });
    render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={details} />);
    const row = screen.getByRole("group", { name: "Fireball" });
    act(() => row.focus());
    expect(useUiStore.getState().inspectedObjectId).toBe(1050);
    const tag = screen.getByRole("button", { name: "Opp 2" });
    act(() => tag.focus());
    expect(useUiStore.getState().inspectedObjectId).toBe(1050);
    vi.useFakeTimers();
    fireEvent.blur(tag, { relatedTarget: document.body });
    act(() => vi.advanceTimersByTime(500));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    fireEvent.keyDown(row, { key: "Enter" });
    expect(useUiStore.getState().inspectedObjectId).toBe(1050);
  });

  it("updates the engine-selected controller's full name and contains tag activation", () => {
    const row = mountEntry();
    const tag = screen.getByRole("button", { name: "Opp 2" });
    act(() => useMultiplayerStore.setState({ playerNames: new Map([[1, "Alexandria the Bold"]]) }));
    expect(tag).toHaveAccessibleName("Alexandria the Bold");
    fireEvent.keyDown(tag, { key: "Enter" });
    expect(dispatchActionMock).not.toHaveBeenCalled();
    fireEvent.click(tag);
    expect(screen.getByRole("tooltip")).toHaveTextContent("Alexandria the Bold");
    expect(dispatchActionMock).not.toHaveBeenCalled();
    fireEvent.click(row);
    expect(dispatchActionMock).toHaveBeenCalledTimes(1);
    fireEvent.blur(tag, { relatedTarget: document.body });
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    act(() => useMultiplayerStore.setState({ playerNames: new Map([[1, ""]]) }));
    expect(tag).toHaveAccessibleName("Opp 2");
    act(() => useGameStore.setState({ gameMode: "online" }));
    act(() => useMultiplayerStore.setState({ activePlayerId: 1 }));
    expect(tag).toHaveAccessibleName("You");
  });

  it("keeps controller identity relative to the local seat during shared turn control", () => {
    setGameStoreForTest({
      gameMode: "ai",
      gameState: gameStateFactory.withStack(entry).params({
        active_player: 1, turn_decision_controller: 0,
      }).build(),
    });
    const view = render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={details} />);
    expect(screen.getByTestId("stack-controller-name")).toHaveAccessibleName("Opp 2");
    view.rerender(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={{ ...details, controller: 0 }} />);
    expect(screen.getByTestId("stack-controller-name")).toHaveAccessibleName("You");
  });
  it("does not turn a long press into a tap or a target selection", () => {
    vi.useFakeTimers();
    const onTap = vi.fn();
    const onHoverChange = vi.fn();
    setGameStoreForTest({
      gameMode: "ai",
      gameState: gameStateFactory.withStack(entry).targetSelection({
        selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: entry.id }] }),
      }).build(),
    });
    render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={details}
      onTap={onTap} onHoverChange={onHoverChange} />);
    const row = screen.getByRole("group", { name: "Fireball" });
    fireEvent.pointerDown(row, { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
    act(() => vi.advanceTimersByTime(500));
    expect(onHoverChange).toHaveBeenCalledWith(true);
    expect(useUiStore.getState().inspectedObjectId).toBe(1050);
    fireEvent.pointerUp(row, { pointerType: "touch", pointerId: 1 });
    fireEvent.click(row);
    expect(onTap).not.toHaveBeenCalled();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    // A subsequent plain tap still reaches the exact target action.
    fireEvent.pointerDown(row, { pointerType: "touch", pointerId: 2, isPrimary: true, button: 0 });
    fireEvent.pointerUp(row, { pointerType: "touch", pointerId: 2 });
    fireEvent.click(row);
    expect(onTap).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).toHaveBeenCalledWith({ type: "ChooseTarget", data: { target: { Object: 50 } } });
  });
});

describe("stack count and fan", () => {
  it.each(["left", "right"] as const)("keeps a counted collapsed tab at the %s edge and updates the next name", (side) => {
    usePreferencesStore.setState({ stackDockSide: side });
    const state = seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(screen.getByText("Stack").parentElement).toHaveTextContent("3");
    expect(screen.getByText("×2")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Collapse stack panel" }));
    const tab = screen.getByRole("button", { name: "Show the stack (3), next: Shock" });
    expect(document.querySelector("[data-stack-entry]")).toBeNull();
    expect(tab).toHaveTextContent("3");
    expect(tab).toHaveClass("w-11", "h-16", side === "left" ? "right-0" : "left-0");
    act(() => useGameStore.setState({ gameState: {
      ...state, stack: state.stack.slice(0, 2), derived: {
        ...state.derived, stack_display_groups: [{ representative: 10, count: 2, member_ids: [10, 11] }],
      },
    } }));
    expect(tab).toHaveAccessibleName("Show the stack (2), next: Opt");
    fireEvent.click(tab);
    expect(screen.getByText("×2")).toBeInTheDocument();
    expect(screen.getByText("Stack").parentElement).toHaveTextContent("2");
  });

  it("raises a covered controller's full-name tooltip on touch without choosing the card", () => {
    seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const covered = screen.getByRole("group", { name: "Opt" });
    const next = screen.getByRole("group", { name: "Shock" });
    expect(Number(covered.style.zIndex)).toBeLessThan(Number(next.style.zIndex));
    const tag = within(covered).getByRole("button", { name: "You" });
    fireEvent.pointerDown(tag, { pointerType: "touch" });
    fireEvent.click(tag);
    expect(tag).toHaveFocus();
    expect(within(covered).getByRole("tooltip")).toHaveTextContent("You");
    expect(Number(covered.style.zIndex)).toBeGreaterThan(Number(next.style.zIndex));
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    act(() => tag.blur());
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    expect(Number(covered.style.zIndex)).toBeLessThan(Number(next.style.zIndex));
  });

  it("keeps keyboard focus raised over pointer hover, then falls back to hover on blur", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1700 });
    const state = seedPanel();
    setGameStoreForTest({ gameState: {
      ...state, derived: {
        ...state.derived,
        stack_entry_details: {
          ...state.derived?.stack_entry_details,
          "10": { source_name: "Opt", kind_label: "Spell", controller: 0,
            targets: [{ target: { Player: 1 }, label: "Opponent" }] },
        },
      },
    } });
    render(<>
      <div data-player-hud="1" />
      <StackDisplay effectiveMultiplayerBoardLayout="focused" />
    </>);
    const focused = screen.getByRole("group", { name: "Shock" });
    const hovered = screen.getByRole("group", { name: "Opt" });
    act(() => focused.focus());
    fireEvent.mouseEnter(hovered);
    expect(Number(focused.style.zIndex)).toBeGreaterThan(Number(hovered.style.zIndex));
    act(() => focused.blur());
    const raisedZIndex = Number(hovered.style.zIndex);
    expect(raisedZIndex).toBeGreaterThan(Number(focused.style.zIndex));
    await waitFor(() => expect(document.querySelector('path[stroke="#C9B037"]')).toBeInTheDocument());
    fireEvent.mouseLeave(hovered);
    expect(Number(hovered.style.zIndex)).toBeLessThan(Number(focused.style.zIndex));
    expect(document.querySelector('path[stroke="#C9B037"]')).not.toBeInTheDocument();
  });

  it.each([1, 1.5, 3])("exposes the entire controller tag at stack scale %s", (scale) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1700 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 1000 });
    usePreferencesStore.setState((state) => ({ flexLayout: {
      ...state.flexLayout, scales: { ...state.flexLayout.scales, stack: scale },
    } }));
    seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const covered = screen.getByRole("group", { name: "Opt" });
    const next = screen.getByRole("group", { name: "Shock" });
    expect(screen.getAllByTestId("stack-controller-name")).toHaveLength(2);
    const tag = within(covered).getByTestId("stack-controller-name");
    // Happy DOM has no layout. Compare the actual rendered CSS lengths, not a
    // copy of stackLayout's formula; changing only the tag's top must fail.
    const tagBottom = Number.parseFloat(covered.style.top)
      + Number.parseFloat(tag.style.top) + Number.parseFloat(tag.style.height);
    expect(tagBottom).toBeGreaterThan(0);
    expect(Number.parseFloat(next.style.top)).toBeGreaterThanOrEqual(tagBottom);
  });

  it.each([1, 2])("draws a readable controller pill inside a transparent hit area that ends a gutter above the fan step (stack scale %s)", (scale) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1700 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 1000 });
    usePreferencesStore.setState((state) => ({ flexLayout: {
      ...state.flexLayout, scales: { ...state.flexLayout.scales, stack: scale },
    } }));
    seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const covered = screen.getByRole("group", { name: "Opt" });
    const next = screen.getByRole("group", { name: "Shock" });
    const tag = within(covered).getByTestId("stack-controller-name");
    const pill = within(tag).getByTestId("stack-controller-name-pill");
    const cardHeight = [covered, ...covered.querySelectorAll<HTMLElement>("[style]")]
      .map((element) => Number.parseFloat(element.style.height)).find((height) => height > 100) ?? Number.NaN;
    // A flat pill, not a 44px disc: proportional to the card (1.6 times its 3.6%-of-card text), never below 18px.
    const pillHeight = Number.parseFloat(pill.style.height);
    expect(pillHeight).toBe(Math.max(18, Math.round(1.6 * Math.max(11, Math.round(cardHeight * 0.036)))));
    expect(pillHeight).toBeGreaterThanOrEqual(18);
    expect(pill).toHaveClass("rounded-full", "truncate");
    // Readable text: at least 11px, 3.6% of the card's height as it grows.
    expect(Number.parseFloat(pill.style.fontSize)).toBeGreaterThanOrEqual(11);
    expect(Number.parseFloat(pill.style.fontSize)).toBe(Math.max(11, Math.round(cardHeight * 0.036)));
    expect(Number.parseFloat(pill.style.minWidth)).toBe(pillHeight);
    expect(Number.parseFloat(pill.style.paddingInline)).toBeGreaterThanOrEqual(7);
    expect(tag.className).not.toMatch(/rounded|bg-(?!transparent)/);
    // The button keeps a 44px (or taller) touch and keyboard target.
    const hitHeight = Math.max(44, pillHeight);
    expect(Number.parseFloat(tag.style.height)).toBe(hitHeight);
    expect(Number.parseFloat(tag.style.minWidth)).toBe(hitHeight);
    // The pill sits inside it, and it never reaches the next card.
    const hitTop = Number.parseFloat(tag.style.top);
    const pillTop = hitTop + Number.parseFloat(tag.style.paddingTop);
    expect(pillTop).toBeGreaterThanOrEqual(hitTop);
    expect(pillTop + pillHeight).toBeLessThanOrEqual(hitTop + hitHeight);
    expect(hitTop).toBeGreaterThanOrEqual(0);
    expect(Number.parseFloat(covered.style.top) + hitTop + hitHeight).toBeLessThanOrEqual(Number.parseFloat(next.style.top));
    // A gutter separates the hit box from the next card, so adjacent boxes never touch,
    // and the whole pill stays exposed above the next card.
    const step = Number.parseFloat(next.style.top) - Number.parseFloat(covered.style.top);
    expect(step).toBeGreaterThanOrEqual(pillTop + pillHeight + 3);
    expect(step).toBe(hitTop + hitHeight + 4);
    expect(step).toBe(Math.ceil(Math.max((9 + Math.ceil((Number.parseFloat(pill.style.fontSize) + 1) * 1.25) + 1) + pillHeight + 4, hitHeight + 4)));
  });

  it("keeps the card title text larger than the player name at every card size", () => {
    for (let height = 100; height <= 700; height += 7) {
      expect(stackNameTitleFontPx(height)).toBeGreaterThan(stackNameTagFontPx(height));
      expect(stackNameTagFontPx(height)).toBeGreaterThanOrEqual(11);
    }
  });

  it("keeps a long controller name on one truncated pill with the full name for assistive tech", () => {
    seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const tag = within(screen.getByRole("group", { name: "Opt" })).getByTestId("stack-controller-name");
    const pill = within(tag).getByTestId("stack-controller-name-pill");
    // The cap is applied inline so it grows with the pill: 80px at the base size, never more than 65% of the card.
    expect(tag.style.maxWidth).toBe("min(80px, 65%)");
    expect(tag).toHaveAttribute("title", tag.getAttribute("aria-label"));
    expect(pill).toHaveClass("truncate", "max-w-full");
  });

  it("keeps header activation local while preserving other global shortcuts", () => {
    function Board() { useKeyboardShortcuts(); return <StackDisplay effectiveMultiplayerBoardLayout="focused" />; }
    const state = seedPanel();
    setGameStoreForTest({ gameMode: "ai", gameState: state });
    render(<Board />);
    const dock = screen.getByRole("button", { name: "Dock stack on the left" });
    fireEvent.keyDown(dock, { key: " " });
    fireEvent.keyDown(dock, { key: "Enter" });
    expect(dispatchActionMock).not.toHaveBeenCalled();
    fireEvent.click(dock);
    expect(usePreferencesStore.getState().stackDockSide).toBe("left");
    fireEvent.keyDown(dock, { key: "F" });
    expect(useUiStore.getState().fullControl).toBe(true);
    fireEvent.keyDown(document.body, { key: " " });
    expect(dispatchActionMock).toHaveBeenCalledWith({ type: "PassPriority" });
  });
});
