import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

import { forgetPassPresses } from "../../../game/passPressState.ts";
import type { GameAction, GameObject, GameState, WaitingFor } from "../../../adapter/types.ts";
import { presentEffect } from "../../../animation/choreography/index.ts";
import { createCardVfxPresenter } from "../../../animation/presenters/cardVfx.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../../animation/presenters/types.ts";
import type { StepEffect } from "../../../animation/types.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePileLossStore } from "../../../stores/pileLossStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObjectWithCoreTypes, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState, buildLegalActionsResult, buildPlayers, buildPriorityWaitingFor, buildPendingCast,
  buildTargetSelectionProgress, buildTargetSelectionSlot, buildTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { buildKeywordViews } from "../../../test/factories/keywordViews.ts";
import { seedBlockRooms } from "../../../test/helpers/gameStoreHelpers.ts";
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
  groups?: GroupedPermanentType[];
  includePreview?: boolean;
  objects?: Record<string, GameObject>;
  activatableObjectIds?: Set<number>;
  boardChoiceObjectIds?: Set<number>;
  selectableSacrificeObjectIds?: Set<number>;
  validTargetObjectIds?: Set<number>;
  committedAttackerIds?: Set<number>;
  showActivationRings?: boolean;
  committedBlockerIds?: Set<number>;
  incomingAttackerCounts?: Map<number, number>;
  zone?: "lands" | "support" | "creatures";
  multiplayerOpponent?: boolean;
  opponentCards?: boolean;
  splitOverview?: boolean;
  waitingFor?: WaitingFor;
} = {}) {
  const groups = options.groups ?? makeGroups(9);
  const objects = options.objects ?? buildObjectMap(
    ...groups.flatMap((group) => group.ids).map((id) => makeObject(id)),
  );
  const state = makeState(objects);
  const waitingFor = options.waitingFor ?? state.waiting_for;
  useGameStore.setState({ gameState: { ...state, waiting_for: waitingFor }, waitingFor });
  const view = (nextGroups: GroupedPermanentType[] = groups) => (
    <BoardInteractionContext.Provider
      value={{
        activatableObjectIds: options.activatableObjectIds ?? new Set(),
        blockableAttackerIds: new Set(),
        boardChoiceObjectIds: options.boardChoiceObjectIds ?? new Set(),
        committedAttackerIds: options.committedAttackerIds ?? new Set(),
        committedBlockerIds: options.committedBlockerIds ?? new Set<number>(),
        incomingAttackerCounts: options.incomingAttackerCounts ?? new Map(),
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
        groups={nextGroups}
        zone={options.zone ?? "lands"}
        side="left"
        multiplayerOpponent={options.multiplayerOpponent}
        opponentCards={options.opponentCards}
        splitOverview={options.splitOverview}
      />
      {options.includePreview ? <GameCardPreview /> : null}
    </BoardInteractionContext.Provider>
  );
  const rendered = render(view());
  return {
    ...rendered,
    regroup: (nextGroups: GroupedPermanentType[]) =>
      rendered.rerender(view(nextGroups)),
  };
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
    forgetPassPresses();
    vi.useRealTimers();
    cleanup();
    restoreEnvironment();
    vi.restoreAllMocks();
    vi.clearAllMocks();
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

  it("holds a collapsed row collapsed across small group-count jitter near the threshold", () => {
    // Group counts jitter ±1 as cards tap/untap or take damage; without
    // hysteresis a crowded row flips between inline cards and the summary
    // tile on every such regroup. Collapse at 9 (over the desktop threshold
    // of 8), then merge one stack away: the row must stay collapsed. Only a
    // real clear-out re-expands it.
    usePreferencesStore.setState({ collapseLands: "auto" });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1400 });
    const view = renderOverflow({ groups: makeGroups(9) });
    expect(screen.getByRole("button", { name: /open lands drawer/i })).toBeInTheDocument();

    view.regroup(makeGroups(8));
    expect(
      screen.getByRole("button", { name: /open lands drawer/i }),
      "one merged stack must not flip a collapsed row back inline",
    ).toBeInTheDocument();

    view.regroup(makeGroups(6));
    expect(
      screen.queryByRole("button", { name: /open lands drawer/i }),
      "a real clear-out re-expands the row",
    ).toBeNull();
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
    act(() => usePileLossStore.setState({ departedIds: new Set([9]) }));
    onTestFinished(() => usePileLossStore.setState({ departedIds: new Set() }));
    const tile = screen.getByRole("button", { name: /open lands drawer/i });
    expect(tile).toHaveAccessibleName(/\(8 lands\)/);

    fireEvent.click(tile);
    expect(screen.getByRole("dialog", { name: "Lands (8)" })).toBeInTheDocument();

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
    function mountPriorityKeyboard(autoPass = false) {
      renderOverflow();
      const gameState = useGameStore.getState().gameState;
      if (!gameState) throw new Error("Overflow fixture must provide gameState");
      const state: GameState = {
        ...gameState,
        auto_pass: autoPass ? { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } : {},
      };
      act(() => {
        useGameStore.setState({ gameState: state, waitingFor: state.waiting_for, gameMode: "ai" });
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
      dispatchActionMock.mockClear();

      const close = openAndFocusClose();
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      fireEvent(close, event);

      expect(event.defaultPrevented).toBe(false);
      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(screen.getByRole("dialog", { name: /lands/i })).toBeInTheDocument();
    });

    it.each([" ", "{Enter}"])("closes the real drawer with keyboard activation %s", async (key) => {
      const user = userEvent.setup();
      mountPriorityKeyboard();
      openAndFocusClose();

      await user.keyboard(key);

      expect(screen.queryByRole("dialog", { name: /lands/i })).not.toBeInTheDocument();
      expect(dispatchActionMock).not.toHaveBeenCalled();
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
      return renderOverflow({ groups, objects, zone: "creatures", opponentCards: true });
    }

    it("fits crowded real cards until their faces would fall below the readable floor", () => {
      let lane = new DOMRect(0, 0, 1600, 600);
      const resize: ResizeObserverCallback[] = [];
      globalThis.ResizeObserver = class {
        constructor(callback: ResizeObserverCallback) { resize.push(callback); }
        observe() {}
        unobserve() {}
        disconnect() {}
      } as unknown as typeof ResizeObserver;
      vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => lane);
      vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => lane.height);
      vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => lane.width);
      usePreferencesStore.setState({ battlefieldCardDisplay: "full_card", tapRotation: "mtga", cardSize: "medium" });
      const { container } = renderCreatures(13);
      expect(screen.queryByRole("button", { name: /open creatures drawer/i })).toBeNull();
      expect(container.querySelectorAll("[data-object-id]")).toHaveLength(13);
      const row = container.querySelector<HTMLElement>('[data-battlefield-row="creatures"]')!;
      expect(parseFloat(row.style.getPropertyValue("--card-h"))).toBeGreaterThanOrEqual(44);
      lane = new DOMRect(0, 0, 120, 90);
      act(() => resize.forEach(callback => callback([], {} as ResizeObserver)));
      expect(screen.getByRole("button", { name: /open creatures drawer/i })).toHaveTextContent("Creatures · 13");
      act(() => usePileLossStore.setState({ departedIds: new Set([12, 13]) }));
      expect(screen.getByRole("button", { name: /open creatures drawer/i })).toHaveTextContent("Creatures · 11");
      expect(screen.getByRole("button", { name: /open creatures drawer/i })).toHaveAccessibleName(/\(11 creatures\)/);
      act(() => usePileLossStore.setState({ departedIds: new Set() }));
      expect(screen.getByRole("button", { name: /open creatures drawer/i })).toHaveAttribute("data-creature-pile-launcher");
      expect(container.querySelectorAll("[data-object-id]")).toHaveLength(1);
      expect(container.querySelector('[data-object-id="1"]')).not.toBeNull();
      expect(container.querySelector('[data-grouped-ids~="13"]')).not.toBeNull();
      expect(screen.queryByText(/click to view all/i)).not.toBeInTheDocument();
    });

    it.each(["reduced motion", "minimal"] as const)(
      "puts the one still arrival ring on the real creature launcher at %s, bounded by the button", (mode) => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
        let lane = new DOMRect(0, 0, 1600, 600);
        const resize: ResizeObserverCallback[] = [];
        globalThis.ResizeObserver = class {
          constructor(callback: ResizeObserverCallback) { resize.push(callback); }
          observe() {}
          unobserve() {}
          disconnect() {}
        } as unknown as typeof ResizeObserver;
        vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => lane);
        vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => lane.height);
        vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => lane.width);
        usePreferencesStore.setState({ battlefieldCardDisplay: "full_card", tapRotation: "mtga", cardSize: "medium" });
        const groups = makeGroups(13);
        groups[12] = { ...groups[12], ids: [13, 14], count: 2 };
        const objects = groups.flatMap((group) => group.ids).map((id) => makeCreature(id));
        const allIds = objects.map((object) => object.id);
        const pre = buildGameState({
          players: buildPlayers([0]),
          objects: buildObjectMap(...objects.map((object) => object.id === 14
            ? { ...object, zone: "Graveyard" as const, incarnation: 1 } : object)),
          battlefield: allIds.filter((id) => id !== 14),
          waiting_for: buildPriorityWaitingFor(),
        });
        const post = buildGameState({
          players: buildPlayers([0]),
          objects: buildObjectMap(...objects.map((object) => object.id === 14
            ? { ...object, zone: "Battlefield" as const, incarnation: 2 } : object)),
          battlefield: allIds,
          waiting_for: buildPriorityWaitingFor(),
        });
        renderOverflow({ groups, objects: buildObjectMap(...objects), zone: "creatures", opponentCards: true });
        lane = new DOMRect(0, 0, 120, 90);
        act(() => resize.forEach((callback) => callback([], {} as ResizeObserver)));
        act(() => useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for }));

        const launcher = screen.getByRole("button", { name: /open creatures drawer/i });
        expect(launcher).toHaveAttribute("data-creature-pile-launcher");
        // BattlefieldRow's overflow host is a contents span inside the positioned controls wrapper.
        const overflowHost = launcher.parentElement!;
        const controls = overflowHost.parentElement!;
        expect(overflowHost).toHaveClass("contents");
        expect(controls).toHaveClass("relative");
        Object.defineProperties(launcher, {
          offsetWidth: { configurable: true, value: 80 },
          offsetHeight: { configurable: true, value: 30 },
        });
        launcher.getBoundingClientRect = () => new DOMRect(300, 400, 80, 30);

        const event = { type: "ZoneChanged", data: {
          object_id: 14, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 },
        } } as const;
        const effect: StepEffect = {
          event, duration: 500,
          pileArrival: { from: { x: 40, y: 700, w: 80, h: 112, angleDeg: 0 }, index: 0, size: 1 },
          boardFlightPacing: 1,
        };
        const spawnCastArc = vi.fn();
        const spawnReveal = vi.fn();
        const summonBurst = vi.fn();
        const classic = {
          spawnCastArc, spawnReveal, particles: { summonBurst },
        } as unknown as ClassicPresenter;
        const context: ChoreographyContext = {
          stepEffects: [effect], owningStepMs: 500, snapshotSeq: 1, pace: 1,
          vfxQuality: mode === "minimal" ? "minimal" : "full",
          reduceMotion: mode === "reduced motion",
          classic,
          cardVfx: createCardVfxPresenter(() => null),
        };
        act(() => useAnimationStore.getState().setAnimationNewState(post));
        presentEffect(effect, context);
        act(() => {
          useGameStore.getState().commitEngineSnapshot(
            { state: post, seq: 1, legalResult: buildLegalActionsResult() },
            { events: [event], presentedEvents: [event] },
          );
        });
        act(() => { vi.advanceTimersByTime(161); });

        const rings = launcher.querySelectorAll<HTMLElement>("[data-arrival-flash]");
        expect(rings).toHaveLength(1);
        expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(1);
        expect(rings[0]?.parentElement).toBe(launcher);
        expect(controls.querySelector("[data-arrival-flash]")?.parentElement).toBe(launcher);
        expect(rings[0]?.style.position).toBe("absolute");
        // The ring is an inset:0 child; the launcher itself must be its containing block, not the wrapper.
        expect(launcher.classList.contains("relative") || launcher.style.position === "relative").toBe(true);
        expect(spawnCastArc).not.toHaveBeenCalled();
        expect(spawnReveal).not.toHaveBeenCalled();
        expect(summonBurst).not.toHaveBeenCalled();
        act(() => { vi.advanceTimersByTime(500); });
        act(() => useAnimationStore.getState().setAnimationNewState(null));
      },
    );

    it("keeps your own creatures on the table, attackers first and scrolling, when no size fits them", () => {
      let lane = new DOMRect(0, 0, 1600, 600);
      const resize: ResizeObserverCallback[] = [];
      globalThis.ResizeObserver = class {
        constructor(callback: ResizeObserverCallback) { resize.push(callback); }
        observe() {}
        unobserve() {}
        disconnect() {}
      } as unknown as typeof ResizeObserver;
      vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => lane);
      vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => lane.height);
      vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => lane.width);
      const groups = makeGroups(13);
      const objects = buildObjectMap(...groups.map(group => makeCreature(group.ids[0])));
      useUiStore.setState({ selectedAttackers: [12, 13] });
      const { container } = renderOverflow({ groups, objects, zone: "creatures" });
      lane = new DOMRect(0, 0, 120, 90);
      act(() => resize.forEach(callback => callback([], {} as ResizeObserver)));
      const scroll = container.querySelector<HTMLElement>("[data-pile-layout=\"scroll\"] [data-card-swing-clip]")!;
      expect(Array.from(scroll.querySelectorAll("[data-object-id]"), element => Number(element.getAttribute("data-object-id"))))
        .toEqual([12, 13, ...Array.from({ length: 11 }, (_, i) => i + 1)]);
      expect(container.querySelector("[data-creature-pile-launcher]")).toBeNull();
      // Two of them have been seen leaving: every number for these cards says so.
      act(() => usePileLossStore.setState({ departedIds: new Set([1, 2]) }));
      onTestFinished(() => usePileLossStore.setState({ departedIds: new Set() }));
      const overview = within(container.querySelector<HTMLElement>("[data-creature-overview]")!);
      expect(overview.getByText("11")).toBeInTheDocument();
      expect(overview.getByText("22/22")).toBeInTheDocument();
      const open = screen.getByRole("button", { name: /open creatures drawer/i });
      expect(open).toHaveAccessibleName(/\(11 creatures\)/);
      fireEvent.click(open);
      const drawer = screen.getByRole("dialog");
      expect(drawer).toHaveAccessibleName("Creatures (11)");
      expect(within(drawer).getByRole("heading", { name: "Creatures (11)" })).toBeInTheDocument();
      expect(within(drawer).getByText("22/22")).toBeInTheDocument();
    });

    it.each(["selected", "committed", "blocker", "committedBlocker", "incoming"] as const)(
      "prioritizes a %s combat participant in the fallback and drawer, not a fully fitted row", (kind) => {
        let lane = new DOMRect(0, 0, 1600, 600);
        const resize: ResizeObserverCallback[] = [];
        globalThis.ResizeObserver = class {
          constructor(callback: ResizeObserverCallback) { resize.push(callback); }
          observe() {}
          unobserve() {}
          disconnect() {}
        } as unknown as typeof ResizeObserver;
        vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => lane);
        vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => lane.height);
        vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => lane.width);
        const groups = makeGroups(13);
        const objects = buildObjectMap(...groups.map(group => makeCreature(group.ids[0])));
        useUiStore.setState({
          selectedAttackers: kind === "selected" ? [12, 13] : [],
          blockerAssignments: kind === "blocker" ? new Map([[12, [1]], [13, [1]]]) : new Map(),
        });
        const { container } = renderOverflow({
          groups, objects, zone: "creatures", opponentCards: true,
          committedAttackerIds: kind === "committed" ? new Set([12, 13]) : new Set(),
          committedBlockerIds: kind === "committedBlocker" ? new Set([12, 13]) : new Set(),
          incomingAttackerCounts: kind === "incoming" ? new Map([[12, 1], [13, 1]]) : new Map(),
        });
        const ids = (root: ParentNode) => Array.from(root.querySelectorAll("[data-object-id]"),
          element => Number(element.getAttribute("data-object-id")));
        expect(ids(container)).toEqual(groups.flatMap(group => group.ids));
        lane = new DOMRect(0, 0, 120, 90);
        act(() => resize.forEach(callback => callback([], {} as ResizeObserver)));
        expect(ids(container)).toEqual([12]);
        fireEvent.click(screen.getByRole("button", { name: /open creatures drawer/i }));
        expect(ids(screen.getByRole("dialog"))).toEqual([12, 13, ...Array.from({ length: 11 }, (_, i) => i + 1)]);
      },
    );

    it.each(["selected", "committed", "blocker", "committedBlocker", "incoming"] as const)(
      "shows a buried %s participant with group coverage and combat marks in the fallback", (kind) => {
        let lane = new DOMRect(0, 0, 1600, 600);
        const resize: ResizeObserverCallback[] = [];
        globalThis.ResizeObserver = class {
          constructor(callback: ResizeObserverCallback) { resize.push(callback); }
          observe() {}
          unobserve() {}
          disconnect() {}
        } as unknown as typeof ResizeObserver;
        vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => lane);
        vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => lane.height);
        vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => lane.width);
        const groups = makeGroups(13);
        groups[11] = { ...groups[11], ids: [12, 14, 15, 16, 17], count: 5 };
        const objects = buildObjectMap(...groups.flatMap(group => group.ids).map(id => makeCreature(id)));
        useUiStore.setState({
          selectedAttackers: kind === "selected" ? [14] : [],
          blockerAssignments: kind === "blocker" ? new Map([[14, [1]]]) : new Map(),
        });
        const { container } = renderOverflow({
          groups, objects, zone: "creatures", opponentCards: true,
          committedAttackerIds: kind === "committed" ? new Set([14]) : new Set(),
          committedBlockerIds: kind === "committedBlocker" ? new Set([14]) : new Set(),
          incomingAttackerCounts: kind === "incoming" ? new Map([[14, 1]]) : new Map(),
          // A staged block counts only against the live prompt it was staged for.
          waitingFor: kind === "blocker" ? { type: "DeclareBlockers", data: {
            player: 0, valid_blocker_ids: [14], valid_block_targets: { 14: [1] }, block_capacities: { 14: 1 },
          } } : undefined,
        });
        if (kind === "blocker") seedBlockRooms({ 14: [1] });
        lane = new DOMRect(0, 0, 120, 90);
        act(() => resize.forEach(callback => callback([], {} as ResizeObserver)));
        const face = container.querySelector('[data-object-id="14"]')!;
        expect(face).not.toBeNull();
        expect(container.querySelectorAll("[data-object-id]")).toHaveLength(1);
        expect(face.getAttribute("data-grouped-ids")?.split(" ")).toEqual(["12", "14", "15", "16", "17"]);
        const shell = face.closest("[data-group-shell]")!;
        expect(container.querySelectorAll("[data-permanent-count]")).toHaveLength(1);
        expect(face.nextElementSibling).toHaveAttribute("data-permanent-count");
        expect(face.nextElementSibling).toHaveTextContent(/^×17$/);
        if (kind !== "incoming") {
          expect(shell.querySelector("[data-pile-ring]")).toHaveClass(
            kind === "blocker" || kind === "committedBlocker" ? "ring-sky-400" : "ring-orange-400",
          );
        }
        if (kind === "selected" || kind === "blocker") expect(shell).toHaveTextContent("sel 1");
        if (kind === "committed") expect(shell).toHaveTextContent("atk 1");
      },
    );

    it("keeps a moderate creature count inline (does not reuse the lower land threshold)", () => {
      // 9 groups would collapse a lands zone, but creatures get more room.
      renderCreatures(9);
      expect(screen.queryByRole("button", { name: /open creatures drawer/i })).not.toBeInTheDocument();
    });

    it("opens every member at a readable drawer size instead of clipping under a header", () => {
      renderCreatures(13, { power: 2, toughness: 3 });
      fireEvent.click(screen.getByRole("button", { name: /open creatures drawer/i }));
      const drawer = screen.getByRole("dialog", { name: /creatures/i });
      expect(drawer.querySelectorAll("[data-object-id]")).toHaveLength(13);
      expect(drawer.querySelector('[data-object-id="13"]')).not.toBeNull();
      expect(drawer).toHaveTextContent("26/39");
      fireEvent.keyDown(window, { key: "Escape" });
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    it("keeps a keyboard-opened marker list in the drawer and restores focus on dismissal", async () => {
      const user = userEvent.setup();
      const groups = makeGroups(13);
      const serra = { ...makeCreature(1, 4, 4), name: "Serra Angel" };
      groups[0] = { ...groups[0], name: serra.name };
      const objects = buildObjectMap(serra, ...groups.slice(1).map(group => makeCreature(group.ids[0])));
      renderOverflow({ groups, objects, zone: "creatures", opponentCards: true });
      act(() => useGameStore.setState(state => ({
        gameState: { ...state.gameState!, derived: buildKeywordViews({
          1: [{ keyword: "Flying", origin: { kind: "printed" } }, { keyword: "Vigilance", origin: { kind: "printed" } }],
        }) },
      })));
      await user.click(screen.getByRole("button", { name: /open creatures drawer/i }));
      const drawer = screen.getByRole("dialog", { name: "Creatures (13)" });
      expect(drawer).toHaveAttribute("aria-modal", "true");
      const markerName = "Keywords of Serra Angel";
      const marker = within(drawer).getByRole("button", { name: markerName });
      act(() => marker.focus());
      const tooltip = screen.getByRole("tooltip", { name: markerName });
      await user.keyboard("{Enter}");
      const list = within(drawer).getByRole("dialog", { name: markerName });
      expect(list).toBe(tooltip);
      expect(list).toHaveFocus();

      const flying = within(within(list).getByRole("list")).getByText("Flying", { exact: true });
      fireEvent.pointerDown(flying);
      expect(list).toBeVisible();
      expect(drawer).toBeVisible();

      // Simulate a containing block off the viewport origin, with borders.
      const { left, top } = list.style;
      vi.spyOn(drawer, "getBoundingClientRect").mockReturnValue(new DOMRect(80, 20, 352, 800));
      vi.spyOn(drawer, "clientLeft", "get").mockReturnValue(1);
      vi.spyOn(drawer, "clientTop", "get").mockReturnValue(2);
      fireEvent(window, new Event("resize"));
      expect(within(drawer).getByRole("dialog", { name: markerName })).toBe(list);
      expect(list).toHaveFocus();
      expect(parseFloat(list.style.left)).toBe(parseFloat(left) - 81);
      expect(parseFloat(list.style.top)).toBe(parseFloat(top) - 22);

      await user.keyboard("{Escape}");
      expect(list).not.toBeInTheDocument();
      expect(drawer).toBeVisible();
      expect(marker).toHaveFocus();

      await user.keyboard("{Enter}");
      const reopened = within(drawer).getByRole("dialog", { name: markerName });
      const close = within(reopened).getByRole("button", { name: "Close" });
      await user.tab();
      expect(close).toHaveFocus();
      await user.keyboard("{Enter}");
      expect(reopened).not.toBeInTheDocument();
      expect(drawer).toBeVisible();
      expect(marker).toHaveFocus();

      await user.keyboard("{Escape}");
      expect(drawer).not.toBeInTheDocument();
    });

    it.each(["mouse", "touch"])("keeps concrete targeting available through the pile by %s", (pointerType) => {
      const groups = makeGroups(13);
      const objects = buildObjectMap(...groups.map(group => makeCreature(group.ids[0])));
      const waitingFor = buildTargetSelectionWaitingFor({ data: {
        player: 0, pending_cast: buildPendingCast(),
        target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Object: 13 }] })],
        selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 13 }] }),
      } });
      renderOverflow({ groups, objects, zone: "creatures", validTargetObjectIds: new Set([13]), waitingFor });
      act(() => useUiStore.setState({ combatMode: null }));
      fireEvent.click(screen.getByRole("button", { name: /open creatures drawer/i }));
      const card = screen.getByRole("dialog").querySelector('[data-object-id="13"]')!;
      fireEvent.pointerDown(card, { pointerType, pointerId: 1, button: 0, isPrimary: true });
      fireEvent.pointerUp(card, { pointerType, pointerId: 1, button: 0, isPrimary: true });
      fireEvent.click(card);
      expect(dispatchActionMock).toHaveBeenCalledWith({
        type: "ChooseTarget", data: { target: { Object: 13 } },
      });
    });

    it("keeps activation available on a non-front member", () => {
      const groups = makeGroups(13);
      const objects = buildObjectMap(...groups.map(group => makeCreature(group.ids[0])));
      renderOverflow({ groups, objects, zone: "creatures", activatableObjectIds: new Set([13]) });
      const action: GameAction = { type: "ActivateAbility", data: { source_id: 13, ability_index: 0 } };
      act(() => {
        useUiStore.setState({ combatMode: null });
        useGameStore.setState({ legalActionsByObject: { 13: [action] } });
      });
      fireEvent.click(screen.getByRole("button", { name: /open creatures drawer/i }));
      fireEvent.click(screen.getByRole("dialog").querySelector('[data-object-id="13"]')!);
      expect(dispatchActionMock).toHaveBeenCalledWith(action);
    });

    it("reaches a hidden attacker while a blocker is pending", () => {
      const groups = makeGroups(13);
      const objects = buildObjectMap(...groups.map(group => makeCreature(group.ids[0])));
      const waitingFor: WaitingFor = { type: "DeclareBlockers", data: {
        player: 0, valid_blocker_ids: [100], valid_block_targets: { 100: [13] },
        block_capacities: { 100: 1 },
      } };
      renderOverflow({ groups, objects, zone: "creatures", waitingFor });
      const combatClickHandler = vi.fn();
      act(() => useUiStore.setState({ combatMode: "blockers", pendingBlocker: 100, combatClickHandler }));
      fireEvent.click(screen.getByRole("button", { name: /open creatures drawer/i }));
      fireEvent.click(screen.getByRole("dialog").querySelector('[data-object-id="13"]')!);
      expect(combatClickHandler).toHaveBeenCalledWith(13);
    });
  });
});
