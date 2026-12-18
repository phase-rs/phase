import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../../../game/dispatch", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  return {
    ...actual,
    // Observed only: these tests have no engine behind them.
    dispatchAction: vi.fn().mockResolvedValue(undefined),
  };
});

import type { GameObject, WaitingFor } from "../../../adapter/types.ts";
import { dispatchAction } from "../../../game/dispatch";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPriorityWaitingFor,
  buildTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { DialogHost } from "../../modal/DialogHost.tsx";
import { ArchenemyPanel } from "../ArchenemyPanel.tsx";
import { SchemesDialog } from "../SchemesDialog.tsx";

function schemeObject(overrides: Partial<GameObject> = {}): GameObject {
  return buildGameObject({
    id: 77,
    card_id: 177,
    zone: "Command",
    name: "Your Puny Minds Cannot Fathom",
    card_types: { supertypes: [], core_types: ["Scheme"], subtypes: [] },
    entered_battlefield_turn: null,
    is_commander: false,
    commander_tax: 0,
    ...overrides,
  });
}

function stateWithArchenemy(overrides = {}) {
  return buildGameState({
    objects: buildObjectMap(schemeObject()),
    next_object_id: 78,
    waiting_for: buildPriorityWaitingFor(),
    next_timestamp: 2,
    derived: {
      archenemy: {
        archenemy: 0,
        scheme_deck_count: 19,
        active_scheme_ids: [77],
        hero_player_ids: [1, 2],
      },
    },
    ...overrides,
  });
}

describe("ArchenemyPanel", () => {
  beforeEach(() => {
    useGameStore.setState({ gameState: null });
  });

  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameState: null });
  });

  it("does not render outside Archenemy", () => {
    const { container } = render(<ArchenemyPanel />);
    expect(container).toBeEmptyDOMElement();
  });

  it("renders the engine-derived active scheme view", () => {
    useGameStore.setState({ gameState: stateWithArchenemy() });

    render(<ArchenemyPanel />);

    expect(screen.getByText("Active scheme")).toBeInTheDocument();
    expect(screen.getByText("Your Puny Minds Cannot Fathom")).toBeInTheDocument();
    expect(screen.getByText("19 in deck")).toBeInTheDocument();
    expect(screen.getByText("2 heroes")).toBeInTheDocument();
  });
});

describe("ArchenemyPanel hover preview", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    useGameStore.setState({ gameState: null });
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 0 });
    useUiStore.setState({ inspectedObjectId: null, hoveredObjectId: null, previewSticky: false });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    cleanup();
    useGameStore.setState({ gameState: null });
  });

  function hoverTarget(name: string): HTMLElement {
    const target = screen.getByRole("img", { name }).closest("[data-card-hover]");
    expect(target).not.toBeNull();
    return target as HTMLElement;
  }

  it("previews the active scheme on hover so its effect text can be read", () => {
    useGameStore.setState({ gameState: stateWithArchenemy() });

    render(<ArchenemyPanel />);
    fireEvent.pointerEnter(hoverTarget("Your Puny Minds Cannot Fathom"), {
      pointerType: "mouse",
    });

    expect(useUiStore.getState().inspectedObjectId).toBe(77);
  });

  it("closes the preview when the pointer leaves the thumbnail", () => {
    useGameStore.setState({ gameState: stateWithArchenemy() });

    render(<ArchenemyPanel />);
    const target = hoverTarget("Your Puny Minds Cannot Fathom");

    fireEvent.pointerEnter(target, { pointerType: "mouse" });
    fireEvent.pointerLeave(target, { pointerType: "mouse", relatedTarget: document.body });

    // The clear is deferred so a spurious leave from a layout shift can be
    // cancelled by a re-enter in the same frame.
    act(() => vi.advanceTimersByTime(50));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("renders every accumulated ongoing scheme as its own hoverable thumbnail", () => {
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(
          schemeObject(),
          schemeObject({ id: 78, card_id: 178, name: "Fear My Authority" }),
        ),
        next_object_id: 79,
        waiting_for: buildPriorityWaitingFor(),
        next_timestamp: 2,
        derived: {
          archenemy: {
            archenemy: 0,
            scheme_deck_count: 18,
            active_scheme_ids: [77, 78],
            hero_player_ids: [1, 2],
          },
        },
      }),
    });

    render(<ArchenemyPanel />);
    fireEvent.pointerEnter(hoverTarget("Fear My Authority"), { pointerType: "mouse" });

    expect(useUiStore.getState().inspectedObjectId).toBe(78);
  });
});

function KeyboardHarness() {
  useKeyboardShortcuts();
  return null;
}

describe("ArchenemyPanel scheme viewer", () => {
  const ACTIVE = "Your Puny Minds Cannot Fathom";

  beforeEach(() => {
    vi.mocked(dispatchAction).mockClear();
    useGameStore.setState({ gameState: null });
    useUiStore.setState({
      schemesDialogOpen: false,
      inspectedObjectId: null,
      hoveredObjectId: null,
      previewSticky: false,
      selectedCardIds: [],
    });
  });

  afterEach(() => {
    vi.useRealTimers();
    cleanup();
    useGameStore.setState({ gameState: null, waitingFor: null });
    useUiStore.setState({ schemesDialogOpen: false });
  });

  // The active scheme differs from every past one, so a test can tell the
  // enlarged active card from a history card.
  function seed(waitingFor: WaitingFor = buildPriorityWaitingFor()) {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = stateWithArchenemy({
      waiting_for: waitingFor,
      derived: {
        archenemy: {
          archenemy: 0,
          scheme_deck_count: 18,
          active_scheme_ids: [77],
          hero_player_ids: [1, 2],
          scheme_history: [
            { name: "Feed the Machine", turn_number: 5 },
            { name: "Realms Befitting My Majesty", turn_number: 3 },
          ],
        },
      },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch, stateHistory: [] });
    return dispatch;
  }

  // As the game page mounts them: the panel on the board, the viewer inside
  // DialogHost, and the window shortcut handler.
  function mountPage() {
    render(
      <>
        <KeyboardHarness />
        <ArchenemyPanel />
        <DialogHost>
          <SchemesDialog />
        </DialogHost>
      </>,
    );
  }

  const opener = () => screen.getByRole("button", { name: `View ${ACTIVE}` });
  const historyButton = () => screen.getByRole("button", { name: "View schemes (2)" });

  function expectViewerContents() {
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByText("Active schemes")).toBeInTheDocument();
    expect(within(dialog).getByRole("img", { name: ACTIVE })).toBeInTheDocument();
    expect(within(dialog).getByText("Recorded schemes (most recent first)")).toBeInTheDocument();
    const items = within(dialog).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(within(items[0]).getByRole("img", { name: "Feed the Machine" })).toBeInTheDocument();
    expect(items[0]).toHaveTextContent("Turn 5");
    expect(within(items[1]).getByRole("img", { name: "Realms Befitting My Majesty" })).toBeInTheDocument();
    expect(items[1]).toHaveTextContent("Turn 3");
  }

  it.each([
    ["the active scheme", opener],
    ["the View schemes button", historyButton],
  ])("opens the viewer from %s, with the active scheme and the history", async (_label, control) => {
    seed();
    mountPage();
    expect(screen.queryByRole("dialog")).toBeNull();

    await userEvent.click(control());

    expectViewerContents();
  });

  it("closes from its close button", async () => {
    seed();
    mountPage();
    await userEvent.click(historyButton());

    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Close" }));

    expect(useUiStore.getState().schemesDialogOpen).toBe(false);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it.each([
    ["Enter", "{Enter}"],
    ["Space", " "],
  ])("%s on each opener opens the viewer and sends no game action", async (_label, key) => {
    seed();
    mountPage();

    for (const control of [opener, historyButton]) {
      act(() => useUiStore.setState({ schemesDialogOpen: false }));
      control().focus();
      await userEvent.keyboard(key);
      expect(useUiStore.getState().schemesDialogOpen).toBe(true);
    }
    expect(dispatchAction).not.toHaveBeenCalled();

    // Reach guard: the same keys on the board pass priority / arm pass-turn.
    act(() => useUiStore.setState({ schemesDialogOpen: false }));
    (document.activeElement as HTMLElement | null)?.blur();
    await userEvent.keyboard(key);
    expect(dispatchAction).toHaveBeenCalled();
  });

  it("a touch hold opens only the preview, and the next keyboard activation opens the viewer", async () => {
    vi.useFakeTimers();
    seed();
    mountPage();
    const thumb = opener();

    fireEvent.pointerDown(thumb, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 1 });
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS + 10));
    fireEvent.pointerUp(thumb, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 1 });
    // The click that ends a pointer press carries a non-zero `detail`.
    fireEvent.click(thumb, { detail: 1 });

    expect(useUiStore.getState().inspectedObjectId).toBe(77);
    expect(useUiStore.getState().schemesDialogOpen).toBe(false);

    // A keyboard activation is a click with no pointer press (`detail` 0).
    fireEvent.keyDown(thumb, { key: "Enter" });
    fireEvent.click(thumb, { detail: 0 });
    expect(useUiStore.getState().schemesDialogOpen).toBe(true);
  });

  it("a touch hold that no click follows does not swallow the next keyboard activation", () => {
    vi.useFakeTimers();
    seed();
    mountPage();
    const thumb = opener();

    fireEvent.pointerDown(thumb, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 1 });
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS + 10));
    fireEvent.pointerUp(thumb, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 1 });
    expect(useUiStore.getState().inspectedObjectId).toBe(77);

    fireEvent.keyDown(thumb, { key: "Enter" });
    fireEvent.click(thumb, { detail: 0 });
    expect(useUiStore.getState().schemesDialogOpen).toBe(true);
  });

  it("Escape closes the viewer and leaves a pending target pick in place", async () => {
    const dispatch = seed(buildTargetSelectionWaitingFor());
    mountPage();
    await userEvent.click(historyButton());
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
    });

    expect(useUiStore.getState().schemesDialogOpen).toBe(false);
    // The key is still held, so it repeats with the viewer already closed.
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", repeat: true, cancelable: true }));
    });
    expect(dispatch).not.toHaveBeenCalledWith({ type: "CancelCast" });

    // Reach guard: with the viewer closed, a fresh Escape cancels the same cast.
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keyup", { key: "Escape", cancelable: true }));
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
    });
    expect(dispatch).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("does not render while closed", () => {
    seed();

    const { container } = render(<SchemesDialog />);

    expect(container).toBeEmptyDOMElement();
  });
});
