import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, GameObject, GameState } from "../../../adapter/types.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObjectWithCoreTypes, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, buildPriorityWaitingFor } from "../../../test/factories/gameStateFactory.ts";
import { passTurnEnvelopes } from "../../../test/factories/passTurnEnvelopes.ts";
import type { GroupedPermanent as GroupedPermanentType } from "../../../viewmodel/battlefieldProps.ts";
import { BattlefieldZoneOverflow } from "../BattlefieldZoneOverflow.tsx";
import { BoardInteractionContext } from "../BoardInteractionContext.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

function KeyboardHarness() {
  useKeyboardShortcuts();
  return <button type="button">Outside shortcuts</button>;
}

vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: ({ cardName }: { cardName: string }) => (
    <div aria-label={cardName} style={{ height: "var(--card-h)", width: "var(--card-w)" }} />
  ),
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

function makeObject(id: number, coreTypes: string[] = ["Land"]): GameObject {
  return buildGameObjectWithCoreTypes(coreTypes, {
    id,
    card_id: id,
    zone: "Battlefield",
    name: `Permanent ${id}`,
    timestamp: id,
    entered_battlefield_turn: null,
    available_mana_pips: [{ type: "Color", data: "Green" }],
  });
}

function makeState(objects: Record<string, GameObject>) {
  const permanents = Object.values(objects);
  return buildGameState({
    players: buildPlayers([0]),
    objects,
    battlefield: permanents.map((object) => object.id),
    exile: [],
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
  });
}

function makeGroups(count: number): GroupedPermanentType[] {
  return Array.from({ length: count }, (_, index) => {
    const id = index + 1;
    return {
      name: `Permanent ${id}`,
      ids: [id],
      count: 1,
      representative: {} as GroupedPermanentType["representative"],
      isUnboundedPile: false,
    };
  });
}

function makeCreature(id: number, power = 2, toughness = 2): GameObject {
  return { ...makeObject(id, ["Creature"]), power, toughness };
}

function renderOverflow(options: {
  capacity?: number;
  groups?: GroupedPermanentType[];
  includePreview?: boolean;
  objects?: Record<string, GameObject>;
  activatableObjectIds?: Set<number>;
  boardChoiceObjectIds?: Set<number>;
  selectableSacrificeObjectIds?: Set<number>;
  validTargetObjectIds?: Set<number>;
  committedAttackerIds?: Set<number>;
  showActivationRings?: boolean;
  zone?: "lands" | "support" | "creatures";
} = {}) {
  const groups = options.groups ?? makeGroups(9);
  const objects = options.objects ?? buildObjectMap(
    ...groups.flatMap((group) => group.ids).map((id) => makeObject(id)),
  );
  useGameStore.setState({ gameState: makeState(objects) });
  const view = (capacity?: number) => (
    <BoardInteractionContext.Provider
      value={{
        activatableObjectIds: options.activatableObjectIds ?? new Set(),
        blockableAttackerIds: new Set(),
        boardChoiceObjectIds: options.boardChoiceObjectIds ?? new Set(),
        committedAttackerIds: options.committedAttackerIds ?? new Set(),
        incomingAttackerCounts: new Map(),
        manaTappableObjectIds: new Set([1]),
        selectableSacrificeObjectIds: options.selectableSacrificeObjectIds ?? new Set(),
        selectableManaCostCreatureIds: new Set(),
        showActivationRings: options.showActivationRings ?? true,
        undoableTapObjectIds: new Set(),
        validAttackerIds: new Set(),
        validTargetObjectIds: options.validTargetObjectIds ?? new Set(),
      }}
    >
      <BattlefieldZoneOverflow
        groups={groups}
        zone={options.zone ?? "lands"}
        capacity={capacity}
        side="left"
      />
      {options.includePreview ? <GameCardPreview /> : null}
    </BoardInteractionContext.Provider>
  );
  const rendered = render(view(options.capacity));
  return { ...rendered, resize: (capacity: number) => rendered.rerender(view(capacity)) };
}

describe("BattlefieldZoneOverflow", () => {
  let restoreEnvironment: () => void;

  beforeEach(() => {
    const game = useGameStore.getState();
    const multiplayer = useMultiplayerStore.getState();
    const preferences = usePreferencesStore.getState();
    const ui = useUiStore.getState();
    const storage = ["phase-preferences", "phase-multiplayer"].map((key) => [key, localStorage.getItem(key)] as const);
    const descriptors = ["innerWidth", "innerHeight", "matchMedia"].map((key) => [key, Object.getOwnPropertyDescriptor(window, key)] as const);
    const observer = Object.getOwnPropertyDescriptor(globalThis, "ResizeObserver");
    restoreEnvironment = () => {
      useGameStore.setState(game, true);
      useMultiplayerStore.setState(multiplayer, true);
      usePreferencesStore.setState(preferences, true);
      useUiStore.setState(ui, true);
      for (const [key, descriptor] of descriptors) {
        if (descriptor) Object.defineProperty(window, key, descriptor);
        else Reflect.deleteProperty(window, key);
      }
      if (observer) Object.defineProperty(globalThis, "ResizeObserver", observer);
      else Reflect.deleteProperty(globalThis, "ResizeObserver");
      for (const [key, value] of storage) {
        if (value === null) localStorage.removeItem(key);
        else localStorage.setItem(key, value);
      }
    };
    // BattlefieldRow instantiates a ResizeObserver for the creatures row; jsdom
    // has no implementation, so a no-op stub keeps inline creature renders alive.
    globalThis.ResizeObserver = class {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1200 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    window.matchMedia = ((query: string) => ({
      matches: query === "(hover: hover)" || query === "(any-hover: hover)",
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })) as unknown as typeof window.matchMedia;
    usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
  });

  afterEach(() => {
    vi.useRealTimers();
    cleanup();
    restoreEnvironment();
    vi.clearAllMocks();
  });

  it("keeps a small row reachable through its drawer when the allocated track is full", () => {
    usePreferencesStore.setState({ collapseLands: "off" });
    renderOverflow({ groups: makeGroups(2), capacity: 1 });
    fireEvent.click(screen.getByRole("button", { name: /open lands drawer/i }));
    expect(screen.getByRole("dialog", { name: /lands/i })).toBeInTheDocument();
    expect(usePreferencesStore.getState().collapseLands).toBe("off");
  });

  it("keeps the open drawer dismissible when its row fits again under off", () => {
    usePreferencesStore.setState({ collapseLands: "off" });
    const original = document.body.style.overflow;
    const { resize } = renderOverflow({ groups: makeGroups(2), capacity: 1 });
    fireEvent.click(screen.getByRole("button", { name: /open lands drawer/i }));
    expect(document.body.style.overflow).toBe("hidden");
    resize(2);
    const dialog = screen.getByRole("dialog", { name: /lands/i });
    fireEvent.click(within(dialog).getAllByRole("button", { name: "Close" })[0]);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.body.style.overflow).toBe(original);
    expect(screen.queryByRole("button", { name: /open lands drawer/i })).toBeNull();
  });

  it("collapses crowded zones into a summary tile with animation anchor ids", () => {
    const { container } = renderOverflow();

    const summary = screen.getByRole("button", { name: /open lands drawer/i });
    expect(summary).toBeInTheDocument();
    expect(container.querySelector('[data-grouped-ids~="9"]')).toBe(summary);
  });

  it("collapses by distinct stack count, not body count", () => {
    // 7 Forests + 2 duals reads as 2 visible stacks — far under the threshold —
    // so a big-but-uniform land row must NOT collapse into the summary tile even
    // though its body count (9) is high. The crowding metric tracks distinct
    // stacks (what the player actually sees), not raw object count.
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 500 });
    const groups: GroupedPermanentType[] = [
      { name: "Forest", ids: [1, 2, 3, 4, 5, 6, 7], count: 7, representative: {} as GroupedPermanentType["representative"], isUnboundedPile: false },
      { name: "Vernal Fen", ids: [8, 9], count: 2, representative: {} as GroupedPermanentType["representative"], isUnboundedPile: false },
    ];

    renderOverflow({ groups });

    expect(screen.queryByRole("button", { name: /open lands drawer/i })).toBeNull();
  });

  it("collapses once distinct stacks exceed the threshold", () => {
    // Nine distinct single-card stacks clear the desktop threshold (8), so the
    // row collapses into the summary tile — the aggregate-space signal the
    // stack-count metric is meant to catch.
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1400 });
    renderOverflow({ groups: makeGroups(9) });

    expect(screen.getByRole("button", { name: /open lands drawer/i })).toBeInTheDocument();
  });

  it("summarizes available land mana with counted pips", () => {
    renderOverflow();

    // Pill shows the untapped count and a "×" multiplier in separate spans.
    expect(screen.getByText("×")).toBeInTheDocument();
    expect(screen.getAllByAltText("G").length).toBeGreaterThanOrEqual(2);
    // Tooltip now reports tapped-vs-untapped availability (all 9 untapped here).
    expect(screen.getByText("9 of 9 untapped")).toBeInTheDocument();
  });

  it("opens and closes the drawer from the summary tile", () => {
    renderOverflow();

    fireEvent.click(screen.getByRole("button", { name: /open lands drawer/i }));
    expect(screen.getByRole("dialog", { name: /lands/i })).toBeInTheDocument();

    fireEvent.click(screen.getAllByRole("button", { name: "Close" })[1]);
    expect(screen.queryByRole("dialog", { name: /lands/i })).not.toBeInTheDocument();
  });

  it("keeps active prompt cues and drawer access while passive summary cues are paused", () => {
    renderOverflow({
      showActivationRings: false,
      activatableObjectIds: new Set([1]),
      boardChoiceObjectIds: new Set([1, 2]),
      selectableSacrificeObjectIds: new Set([1]),
      validTargetObjectIds: new Set([2]),
    });
    const summary = screen.getByRole("button", { name: /open lands drawer/i });
    expect(summary.classList.contains("ring-cyan-300/40")).toBe(true);
    expect(summary.querySelector(".bg-cyan-400")).toBeNull();
    expect(summary.querySelector(".bg-indigo-400")).toBeNull();
    expect(summary.querySelector(".bg-lime-300")).not.toBeNull();
    expect(summary.querySelector(".bg-red-500")).not.toBeNull();
    expect(summary.querySelector(".bg-sky-400")).not.toBeNull();
    fireEvent.click(summary);
    expect(screen.queryByRole("dialog")).not.toBeNull();
  });

  describe("global activation boundary", () => {
    const legacyDispatch = vi.fn<(action: GameAction) => Promise<GameEvent[]>>();

    function mountPriorityKeyboard(autoPass = false) {
      renderOverflow();
      const gameState = useGameStore.getState().gameState;
      if (!gameState) throw new Error("Overflow fixture must provide gameState");
      const state: GameState = {
        ...gameState,
        auto_pass: autoPass ? { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } : {},
      };
      act(() => {
        useGameStore.setState({ gameState: state, waitingFor: state.waiting_for, gameMode: "ai", dispatch: legacyDispatch });
        useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
        useUiStore.setState({ helpSheetOpen: false, flexEditMode: false });
      });
      render(<KeyboardHarness />);
      return state;
    }

    function openAndFocusClose() {
      fireEvent.click(screen.getByRole("button", { name: /open lands drawer/i }));
      const panel = screen.getByRole("dialog", { name: /lands/i });
      const close = within(panel).getByRole("button", { name: "Close" });
      close.focus();
      expect(close).toHaveFocus();
      return close;
    }

    beforeEach(() => {
      dispatchActionMock.mockReset().mockResolvedValue(undefined);
      legacyDispatch.mockReset().mockResolvedValue([]);
      usePreferencesStore.setState({ collapseLands: "auto" });
    });

    it.each([
      { key: " ", autoPass: false },
      { key: "Enter", autoPass: false },
      { key: "Enter", autoPass: true },
      { key: "Spacebar", autoPass: false },
    ])("leaves drawer $key defaults alone with auto-pass=$autoPass", ({ key, autoPass }) => {
      mountPriorityKeyboard(autoPass);
      // Same-state reach control: the mounted hook really can pass Priority.
      const outside = screen.getByRole("button", { name: "Outside shortcuts" });
      outside.focus();
      fireEvent.keyDown(outside, { key: " " });
      expect(dispatchActionMock.mock.calls).toEqual([[{ type: "PassPriority" }]]);
      expect(legacyDispatch).not.toHaveBeenCalled();
      dispatchActionMock.mockClear();

      const close = openAndFocusClose();
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      fireEvent(close, event);

      expect(event.defaultPrevented).toBe(false);
      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(legacyDispatch).not.toHaveBeenCalled();
      expect(screen.getByRole("dialog", { name: /lands/i })).toBeInTheDocument();
    });

    it.each([" ", "{Enter}"])("closes the real drawer with keyboard activation %s", async (key) => {
      const user = userEvent.setup();
      mountPriorityKeyboard();
      openAndFocusClose();

      await user.keyboard(key);

      expect(screen.queryByRole("dialog", { name: /lands/i })).not.toBeInTheDocument();
      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(legacyDispatch).not.toHaveBeenCalled();
    });

    it.each(["button", "body"])("retains outside Space and auto-pass toggling on %s", (target) => {
      const gameState = mountPriorityKeyboard();
      const outside = target === "body" ? document.body : screen.getByRole("button", { name: "Outside shortcuts" });
      if (target === "button") outside.focus();
      fireEvent.keyDown(outside, { key: " " });
      fireEvent.keyDown(outside, { key: "Enter" });
      act(() => {
        // The engine publishes that the viewer can cancel its own armed request.
        useGameStore.setState({
          gameState: { ...gameState, auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } },
          viewerInteraction: passTurnEnvelopes.plainOwnRequest.viewerInteraction,
        });
      });
      fireEvent.keyDown(outside, { key: "Enter" });

      expect(dispatchActionMock.mock.calls).toEqual([
        [{ type: "PassPriority" }],
        [{ type: "SetAutoPass", data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } }],
        [{ type: "CancelAutoPass" }],
      ]);
      expect(legacyDispatch).not.toHaveBeenCalled();
    });
  });

  it("surfaces action badges from board interaction state", () => {
    renderOverflow({ validTargetObjectIds: new Set([2]) });

    expect(screen.getByText(/target 1/i)).toBeInTheDocument();
    expect(screen.getByText(/mana 1/i)).toBeInTheDocument();
  });

  // V24 — this component is the SECOND consumer of the affordance pair this PR
  // re-plumbs (`:378`/`:382` destructured from `useBoardInteractionState()`,
  // read at `:407`/`:410`), and its `activatableObjectIds` read was unaudited:
  // the sibling `manaTappableObjectIds` read is already load-bearing (the stub
  // seeds `new Set([1])` and the badge test above asserts `/mana 1/i`), but the
  // activatable read could be DELETED with the whole board suite still green.
  // QUOTED (plan §7.0, the two arms of one recipe — the sibling is the control
  // that makes the silent arm readable):
  //   `R8BZO[mutant-DELETE-activatable-read@407]  Tests 130 passed (130) `
  //   `R8BZO[mutant-DELETE-mana-read@410] Tests 1 failed | 129 passed (130) `
  // MEASURED (drop side — the `:407` read deleted): `Unable to find an element
  //   with the text: /^act 2$/i`.
  // MEASURED (always side — `activatable++` made unconditional, i.e. count the
  //   whole group instead of the set): `act 9` renders and the anchored matcher
  //   fails. The count is asserted against the SEEDED SET, never the group size,
  //   which is what makes "count everything" visible.
  it("counts only the activatable ids the board published, not the whole group", () => {
    renderOverflow({ activatableObjectIds: new Set([2, 5]) });

    expect(screen.getByText(/^act 2$/i)).toBeInTheDocument();
  });

  it("surfaces hidden board-choice permanents as interactive", () => {
    renderOverflow({ boardChoiceObjectIds: new Set([2]) });

    const summary = screen.getByRole("button", { name: /open lands drawer/i });
    expect(screen.getByText(/pick 1/i)).toBeInTheDocument();
    expect(summary.className).toContain("border-cyan-300");
  });

  it("uses the shared battlefield hover preview inside the drawer", () => {
    renderOverflow({ includePreview: true });

    fireEvent.click(screen.getByRole("button", { name: /open lands drawer/i }));
    const drawerCard = document.querySelector('[data-object-id="1"]');
    expect(drawerCard).not.toBeNull();

    fireEvent.pointerEnter(drawerCard as Element, { pointerType: "mouse" });

    expect(useUiStore.getState().inspectedObjectId).toBe(1);
    expect(screen.getAllByAltText("Permanent 1").length).toBeGreaterThan(0);
  });

  it("does not add a drawer-only hover preview when battlefield hover is disabled", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 500 });
    renderOverflow({ includePreview: true });

    fireEvent.click(screen.getByRole("button", { name: /open lands drawer/i }));
    const drawerCard = document.querySelector('[data-object-id="1"]');
    expect(drawerCard).not.toBeNull();

    fireEvent.pointerEnter(drawerCard as Element, { pointerType: "mouse" });
    fireEvent.mouseMove(drawerCard as Element, { clientX: 24, clientY: 24 });

    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(document.querySelector("[data-card-preview]")).not.toBeInTheDocument();
  });

  it("opens the mobile preview from long-press when hover is disabled", () => {
    vi.useFakeTimers();
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 500 });
    renderOverflow({ includePreview: true });

    fireEvent.click(screen.getByRole("button", { name: /open lands drawer/i }));
    const drawerCard = document.querySelector('[data-object-id="1"]');
    expect(drawerCard).not.toBeNull();

    fireEvent.pointerDown(drawerCard as Element, {
      button: 0,
      clientX: 10,
      clientY: 10,
      isPrimary: true,
      pointerId: 1,
      pointerType: "touch",
    });
    act(() => {
      vi.advanceTimersByTime(500);
    });

    expect(useUiStore.getState().inspectedObjectId).toBe(1);
    expect(screen.getAllByAltText("Permanent 1").length).toBeGreaterThan(0);
  });

  describe("creatures zone", () => {
    function renderCreatures(count: number, extra: { power?: number; toughness?: number } = {}) {
      const groups = makeGroups(count);
      const objects = Object.fromEntries(
        groups.flatMap((group) => group.ids).map((id) => [id, makeCreature(id, extra.power, extra.toughness)]),
      );
      return renderOverflow({ groups, objects, zone: "creatures" });
    }

    it("collapses to the scrollable overview only past the higher creature threshold", () => {
      renderCreatures(13);
      expect(screen.getByRole("button", { name: /open creatures drawer/i })).toBeInTheDocument();
    });

    it("keeps a moderate creature count inline (does not reuse the lower land threshold)", () => {
      // 9 groups would collapse a lands zone, but creatures get more room.
      renderCreatures(9);
      expect(screen.queryByRole("button", { name: /open creatures drawer/i })).not.toBeInTheDocument();
    });

    it("summarizes aggregate power/toughness in the overview header", () => {
      renderCreatures(13, { power: 2, toughness: 3 });
      expect(screen.getByText("26/39")).toBeInTheDocument();
    });

    it("floats combat participants to the front for priority visibility", () => {
      const groups = makeGroups(13);
      const objects = Object.fromEntries(
        groups.flatMap((group) => group.ids).map((id) => [id, makeCreature(id)]),
      );
      // Commit the last creature as an attacker; it should sort to the front.
      renderOverflow({ groups, objects, zone: "creatures", committedAttackerIds: new Set([13]) });
      const renderedIds = Array.from(document.querySelectorAll("[data-object-id]"))
        .map((el) => el.getAttribute("data-object-id"));
      expect(renderedIds[0]).toBe("13");
    });
  });
});
