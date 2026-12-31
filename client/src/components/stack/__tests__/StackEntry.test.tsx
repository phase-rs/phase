import { act } from "react";
import { AnimatePresence } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";

import { StackEntry } from "../StackEntry.tsx";
import { StackPanelLeavingContext } from "../stackPanelLeaving.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { SPECTATOR_PLAYER_ID } from "../../../constants/game.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import type { GameObject, GameState, StackEntry as StackEntryType, StackEntryDisplay } from "../../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import projectedElectrolyze from "../../../test/fixtures/electrolyze-spectator-stack.json";
import {
  buildChooseXValueWaitingFor,
  buildCopyTargetSlot,
  buildFormatConfig,
  buildGameState,
  buildPendingCast,
  buildPlayer,
  buildPriorityWaitingFor,
  buildStackEntry,
  buildTargetSelectionProgress,
  copyTargetChoiceWaitingForFactory,
  copyRetargetWaitingForFactory,
  exploreChoiceWaitingForFactory,
  populateChoiceWaitingForFactory,
  retargetChoiceWaitingForFactory,
  returnAsAuraTargetWaitingForFactory,
  targetSelectionWaitingForFactory,
  triggerTargetSelectionWaitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

const { dispatchActionMock } = vi.hoisted(() => ({ dispatchActionMock: vi.fn() }));
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

function createGameState(overrides: Partial<GameState> = {}): GameState {
  return buildGameState({
    next_object_id: 100,
    next_timestamp: 1,
    ...overrides,
  });
}

describe("StackEntry", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    dispatchActionMock.mockClear();
    // `uiStore` is a module singleton with no `reset()` action, so
    // `inspectedObjectId` otherwise leaks across rows and a row that never
    // clicks can inherit a prior row's value and pass vacuously.
    useUiStore.setState({ inspectedObjectId: null });
  });

  afterEach(() => {
    cleanup();
  });

  describe("while a copy of the source is on its way to the entry", () => {
    const FIRST = 71;
    const SECOND = 72;
    const THIRD = 73;
    const ability = buildStackEntry({
      id: FIRST, source_id: 42, controller: 0,
      kind: { type: "ActivatedAbility", data: { source_id: 42, ability: { targets: [], description: "{R}: This creature gets +1/+0 until end of turn." } } },
    });
    const show = (props: { groupedObjectIds?: number[]; failedIds?: ReadonlySet<number> } = {}) => {
      useGameStore.setState({
        gameState: createGameState({ objects: buildObjectMap(buildGameObject({
          id: 42, name: "Shivan Dragon", power: 5, toughness: 5, keywords: ["Flying"],
          mana_cost: { type: "Cost", shards: ["Red", "Red"], generic: 4 },
          card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Dragon"] },
        })), stack: [ability] }),
      });
      return render(<StackEntry calloutOpen entry={ability} groupedObjectIds={[FIRST, SECOND]} groupCount={2}
        index={0} isTop={false} cardSize={{ width: 112, height: 156 }} {...props} />);
    };
    /** The text bubble looks for its place on the frame after it mounts. */
    const placed = () => act(async () => {
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
    });
    const count = () => screen.queryByTestId("stack-group-count")?.textContent;
    afterEach(() => {
      for (const id of [FIRST, SECOND, THIRD]) useAnimationStore.getState().unveilFlight(id);
    });

    it("counts a new member of the group once its own copy lands", async () => {
      useAnimationStore.getState().veilFlight(SECOND);
      show();
      await placed();
      expect(count()).toBeUndefined();
      expect(screen.queryByTestId("stack-callout"), "the entry already there keeps its text").not.toBeNull();
      act(() => useAnimationStore.getState().unveilFlight(SECOND));
      expect(count()).toBe("×2");
    });

    it("counts a member out once when its targets turn illegal before its copy lands", () => {
      useAnimationStore.getState().veilFlight(THIRD);
      // The panel's own count has already dropped the failed member.
      show({ groupedObjectIds: [FIRST, SECOND, THIRD], failedIds: new Set([THIRD]) });
      expect(count()).toBe("×2");
    });

    it("shows a hidden entry's text only with the entry", async () => {
      useAnimationStore.getState().veilFlight(FIRST);
      show();
      await placed();
      expect(screen.queryByTestId("stack-callout")).toBeNull();
      act(() => useAnimationStore.getState().unveilFlight(FIRST));
      await placed();
      expect(screen.queryByTestId("stack-callout")).not.toBeNull();
    });
  });

  it("renders the live pending_cast cost for an in-flight X spell instead of the printed base cost", () => {
    const entry: StackEntryType = buildStackEntry({
      id: 77,
      source_id: 42,
      controller: 0,
      kind: {
        type: "Spell",
        data: {
          card_id: 1,
          actual_mana_spent: 0,
        },
      },
    });
    const pendingCast = buildPendingCast({
      object_id: 42,
      card_id: 1,
      ability: { targets: [] },
      cost: { type: "Cost", shards: ["X", "Red", "Red"], generic: 0 },
    });

    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObject({
          id: 42,
          card_id: 1,
          name: "Crackle with Power",
          zone: "Stack",
          mana_cost: { type: "Cost", shards: ["X", "Red", "Red"], generic: 2 },
          card_types: { core_types: ["Sorcery"], subtypes: [], supertypes: [] },
          color: ["Red"],
          base_color: ["Red"],
        }),
      ),
      stack: [entry],
      waiting_for: buildChooseXValueWaitingFor({
        data: {
          player: 0,
          min: 0,
          max: 3,
          pending_cast: pendingCast,
        },
      }),
      has_pending_cast: true,
      pending_cast: pendingCast,
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
      });
    });

    render(
      <StackEntry
        entry={entry}
        index={0}
        isTop
        isPending
        cardSize={{ width: 120, height: 168 }}
      />,
    );

    expect(screen.getByAltText("X")).toBeInTheDocument();
    expect(screen.getAllByAltText("R")).toHaveLength(2);
    expect(screen.queryByAltText("2")).not.toBeInTheDocument();
  });

  it("raises its entry after a long press", () => {
    vi.useFakeTimers();
    const onHoverChange = vi.fn();
    const entry = buildStackEntry({ id: 77, source_id: 42 });

    render(
      <StackEntry
        entry={entry}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
        onHoverChange={onHoverChange}
      />,
    );

    fireEvent.pointerDown(document.querySelector('[data-stack-entry="77"]')!, {
      button: 0,
      clientX: 12,
      clientY: 12,
      isPrimary: true,
      pointerId: 1,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(500));

    expect(onHoverChange).toHaveBeenCalledWith(true);
    vi.useRealTimers();
  });

  it("keeps a long press made during a refusal's preview suppression for when it ends", () => {
    vi.useFakeTimers();
    try {
      const entry = buildStackEntry({ id: 77, source_id: 42 });
      render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);
      act(() => useUiStore.getState().suppressCardReturnPreview("refusal"));

      fireEvent.pointerDown(document.querySelector('[data-stack-entry="77"]')!, {
        button: 0, clientX: 12, clientY: 12, isPrimary: true, pointerId: 1, pointerType: "touch",
      });
      act(() => vi.advanceTimersByTime(500));
      act(() => useUiStore.getState().releaseCardReturnPreview("refusal"));

      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewSticky: true });
    } finally {
      act(() => useUiStore.getState().dismissPreview());
      vi.useRealTimers();
    }
  });

  describe("a long-pressed preview and the pointer leaving the card", () => {
    function longPressedEntry() {
      const entry = buildStackEntry({ id: 77, source_id: 42 });
      const view = render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);
      const card = document.querySelector('[data-stack-entry="77"]')!;
      fireEvent.mouseOver(card);
      fireEvent.pointerDown(card, {
        button: 0, clientX: 12, clientY: 12, isPrimary: true, pointerId: 1, pointerType: "mouse",
      });
      act(() => vi.advanceTimersByTime(500));
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewSticky: true, previewOwner: "stack:77" });
      return { card, view };
    }

    afterEach(() => {
      act(() => useUiStore.getState().dismissPreview());
      useUiStore.getState().setAltHeld(false);
      vi.useRealTimers();
    });

    it("keeps the Alt-pinned preview when the pointer leaves the card to read its rulings", () => {
      vi.useFakeTimers();
      const { card } = longPressedEntry();
      act(() => useUiStore.getState().setAltHeld(true));
      fireEvent.mouseLeave(card);
      act(() => vi.advanceTimersByTime(500));
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewOwner: "stack:77" });
    });

    it("closes the preview when the pointer leaves the card and Alt is not held", () => {
      vi.useFakeTimers();
      const { card } = longPressedEntry();
      fireEvent.mouseLeave(card);
      act(() => vi.advanceTimersByTime(500));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });

    it("still closes by owner a request a refusal holds back, even with Alt held", () => {
      vi.useFakeTimers();
      const entry = buildStackEntry({ id: 77, source_id: 42 });
      render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);
      const card = document.querySelector('[data-stack-entry="77"]')!;
      fireEvent.mouseOver(card);
      act(() => useUiStore.getState().suppressCardReturnPreview("refusal"));
      fireEvent.click(card);
      act(() => useUiStore.getState().setAltHeld(true));
      fireEvent.mouseLeave(card);
      act(() => useUiStore.getState().releaseCardReturnPreview("refusal"));
      act(() => vi.advanceTimersByTime(500));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });

    it("closes an Alt-pinned preview when the entry itself leaves the stack", () => {
      vi.useFakeTimers();
      const { view } = longPressedEntry();
      act(() => useUiStore.getState().setAltHeld(true));
      view.unmount();
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });
  });

  it("keeps a click made during a refusal's preview suppression for when it ends", () => {
    const entry = buildStackEntry({ id: 77, source_id: 42 });
    render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);
    act(() => useUiStore.getState().suppressCardReturnPreview("refusal"));

    fireEvent.click(document.querySelector('[data-stack-entry="77"]')!);
    act(() => useUiStore.getState().releaseCardReturnPreview("refusal"));

    expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewSticky: true });
    act(() => useUiStore.getState().dismissPreview());
  });

  // A wide touch device: the tap-to-flip preview follows a touch request, as a long press's does,
  // and a mouse or keyboard activation keeps the desktop preview.
  it.each(["touch", "mouse", "keyboard"] as const)(
    "keeps the input of a %s activation made during a refusal for the preview it reveals",
    (input) => {
      const innerWidth = window.innerWidth;
      Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
      const delver = buildGameObject({
        id: 42,
        name: "Delver of Secrets",
        zone: "Stack",
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
        back_face: {
          name: "Insectile Aberration",
          power: 3,
          toughness: 2,
          card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Insect"] },
          mana_cost: { type: "NoCost" },
          keywords: [],
          abilities: [],
          color: ["Blue"],
        },
      });
      useGameStore.setState({ gameState: createGameState({ objects: buildObjectMap(delver) }) });
      const entry = buildStackEntry({ id: 77, source_id: delver.id });
      try {
        render(
          <>
            <StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />
            <GameCardPreview />
          </>,
        );
        const card = document.querySelector<HTMLElement>('[data-stack-entry="77"]')!;
        act(() => useUiStore.getState().suppressCardReturnPreview("refusal"));
        fireEvent.mouseOver(card);
        if (input === "keyboard") {
          fireEvent.keyDown(card, { key: "Enter" });
        } else {
          const press = { button: 0, clientX: 12, clientY: 12, isPrimary: true, pointerId: 1, pointerType: input };
          fireEvent.pointerDown(card, press);
          fireEvent.pointerUp(card, press);
          fireEvent(card, new PointerEvent("click", { bubbles: true, detail: 1, pointerType: "mouse" }));
        }
        act(() => useUiStore.getState().releaseCardReturnPreview("refusal"));

        expect(useUiStore.getState()).toMatchObject({
          inspectedObjectId: delver.id, previewSticky: true, previewInput: input === "touch" ? "touch" : "other",
        });
        const flip = screen.queryByRole("button", { name: /Flip/ });
        if (input === "touch") {
          expect(flip).toBeInTheDocument();
          fireEvent.mouseLeave(card, { relatedTarget: flip });
          expect(useUiStore.getState().inspectedObjectId).toBe(delver.id);
          fireEvent.mouseOver(card, { relatedTarget: flip });
          expect(useUiStore.getState()).toMatchObject({ previewInput: "touch", previewSticky: true });
        } else {
          expect(flip).not.toBeInTheDocument();
        }
        fireEvent.mouseLeave(card, { relatedTarget: document.body });
        expect(useUiStore.getState().inspectedObjectId).toBeNull();
      } finally {
        act(() => {
          useUiStore.getState().releaseCardReturnPreview("refusal");
          useUiStore.getState().dismissPreview();
        });
        Object.defineProperty(window, "innerWidth", { configurable: true, value: innerWidth });
      }
    },
  );

  it("identifies the represented stack object and compact group for contextual errors", () => {
    const entry = buildStackEntry({ id: 77, source_id: 42 });

    render(
      <StackEntry
        entry={entry}
        groupedObjectIds={[77, 78]}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
      />,
    );

    expect(document.querySelector('[data-stack-entry="77"]')).toHaveAttribute("data-object-id", "77");
    expect(document.querySelector('[data-stack-entry="77"]')).toHaveAttribute("data-grouped-ids", "77 78");
  });

  it("offers Revoke for an AllCopies yield after the source token has ceased", async () => {
    // CR 400.7 + CR 704.5d: a ceased token is gone from `objects`, so the entry
    // has no live source object to read a card_id from — the menu must match the
    // standing AllCopies yield via the engine-stamped `source_card_id` instead.
    const entry: StackEntryType = buildStackEntry({
      id: 77,
      source_id: 42,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: {
          source_id: 42,
          ability: { targets: [], source_card_id: 7 },
          source_name: "Ophiomancer",
        },
      },
    });
    const gameState = createGameState({
      objects: {},
      stack: [entry],
      priority_yields: [{ player: 0, target: { AllCopies: { card_id: 7 } } }],
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(
      <StackEntry calloutOpen entry={entry} index={0} isTop isPending cardSize={{ width: 120, height: 168 }} />,
    );

    // The yield button in the ability's open callout opens the menu on a plain tap — no
    // hidden long-press. Its label reflects the standing yield ("Auto-passing…").
    fireEvent.click(await screen.findByRole("button", { name: /auto-pass/i }));

    expect(screen.getByText("Revoke")).toBeInTheDocument();
  });

  describe("a covered ability row's strip", () => {
    const ability: StackEntryType = buildStackEntry({
      id: 77,
      source_id: 42,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 42, ability: { targets: [], source_card_id: 7 }, source_name: "Ophiomancer" },
      },
    });
    const mount = (calloutOpen: boolean, handlers: { onTap?: () => void; onDismissCallout?: () => void; onAskCallout?: () => void; onClaimCallout?: () => void } = {}) => {
      const gameState = createGameState({ objects: {}, stack: [ability] });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      return render(
        <StackEntry calloutOpen={calloutOpen} entry={ability} index={0} isTop={false} cardSize={{ width: 112, height: 156 }} {...handlers} />,
      );
    };
    const card = () => document.querySelector<HTMLElement>('[data-stack-entry="77"]')!;

    it("opens its bubble on the first tap, inspecting nothing; the next tap inspects", () => {
      const onTap = vi.fn();
      const { rerender } = mount(false, { onTap });
      fireEvent.pointerDown(card(), { pointerType: "touch" });
      act(() => card().focus());
      fireEvent.pointerUp(card(), { pointerType: "touch" });
      fireEvent.click(card());
      expect(onTap).toHaveBeenCalledTimes(1);
      expect(useUiStore.getState().inspectedObjectId).toBeNull();

      rerender(<StackEntry calloutOpen entry={ability} index={0} isTop={false} cardSize={{ width: 112, height: 156 }} onTap={onTap} />);
      fireEvent.pointerDown(card(), { pointerType: "touch" });
      fireEvent.pointerUp(card(), { pointerType: "touch" });
      fireEvent.click(card());
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
    });

    it("still inspects on a mouse click", () => {
      mount(false);
      fireEvent.pointerDown(card(), { pointerType: "mouse" });
      fireEvent.pointerUp(card(), { pointerType: "mouse" });
      fireEvent.click(card());
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
    });

    // Howard, 2026-12-06: the mock-up's bolt tab on the card shrinks its bubble back into the
    // card and opens it again.
    it("has a bolt tab that shuts its open bubble and claims a shut one", () => {
      const onDismissCallout = vi.fn();
      const onAskCallout = vi.fn();
      const onClaimCallout = vi.fn();
      const onTap = vi.fn();
      const { rerender } = mount(false, { onDismissCallout, onAskCallout, onClaimCallout, onTap });
      const tab = () => screen.getByTestId("stack-callout-toggle");
      expect(tab()).toHaveAccessibleName("Show ability text");
      expect(tab()).toHaveAttribute("aria-expanded", "false");
      fireEvent.click(tab());
      expect(onClaimCallout).toHaveBeenCalledTimes(1);
      expect(onDismissCallout).not.toHaveBeenCalled();
      rerender(<StackEntry calloutOpen entry={ability} index={0} isTop={false} cardSize={{ width: 112, height: 156 }} onDismissCallout={onDismissCallout} onAskCallout={onAskCallout} onClaimCallout={onClaimCallout} onTap={onTap} />);
      expect(tab()).toHaveAccessibleName("Hide ability text");
      expect(tab()).toHaveAttribute("aria-expanded", "true");
      expect(tab()).toHaveAttribute("aria-controls", screen.getByTestId("stack-callout").id);
      fireEvent.click(tab());
      expect(onDismissCallout).toHaveBeenCalledTimes(1);
      expect(onClaimCallout).toHaveBeenCalledTimes(1);
      // Its own press: not the card's click, inspect or tap.
      expect(onAskCallout).not.toHaveBeenCalled();
      expect(onTap).not.toHaveBeenCalled();
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });

    // Sol, 2026-12-06: focus on the tab must not swallow the game's shortcuts. Its keys are
    // the card's: Enter and Space stay on it (the card keeps a nested control's activation
    // keys), every other key reaches the window's shortcuts.
    it("lets keys other than Enter and Space reach the game's shortcuts from its bolt tab", () => {
      mount(true);
      const tab = screen.getByTestId("stack-callout-toggle");
      const reached: string[] = [];
      const onWindowKey = (event: KeyboardEvent) => reached.push(event.key);
      window.addEventListener("keydown", onWindowKey);
      try {
        act(() => tab.focus());
        for (const key of ["?", "f", "z", "Enter", " "]) fireEvent.keyDown(tab, { key });
      } finally {
        window.removeEventListener("keydown", onWindowKey);
      }
      expect(reached).toEqual(["?", "f", "z"]);
    });

    it("shuts its bubble on Escape from the card, or from inside the bubble back to the card", async () => {
      const onDismissCallout = vi.fn();
      mount(true, { onDismissCallout });
      const bell = await screen.findByRole("button", { name: /auto-pass/i });
      act(() => card().focus());
      // Reach guard: focus arriving at the card from outside does open its preview.
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
      // Escape on the card shuts the bubble and puts the card's preview away.
      fireEvent.keyDown(card(), { key: "Escape" });
      expect(onDismissCallout).toHaveBeenCalledTimes(1);
      expect(useUiStore.getState().inspectedObjectId).toBeNull();

      // Focus arrives again (its preview opens), then moves into the bubble: the preview stays.
      act(() => card().blur());
      act(() => card().focus());
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
      act(() => bell.focus());
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
      // Escape inside the bubble: focus goes back to the live card, and no preview is left open
      // or opened by that return.
      fireEvent.keyDown(bell, { key: "Escape" });
      expect(onDismissCallout).toHaveBeenCalledTimes(2);
      expect(document.activeElement).toBe(card());
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });
  });

  // The callout is portaled to the end of <body>, so the browser's own Tab order reaches it
  // last. Tab bridges card -> callout -> after the card only when focus came from the card;
  // focus that arrived from the page's last control must leave natively, or Tab loops forever.
  it("bridges Tab through the callout only when focus came from its card", async () => {
    const rects = vi.spyOn(Element.prototype, "getClientRects").mockReturnValue({ length: 1 } as DOMRectList);
    const entry: StackEntryType = buildStackEntry({
      id: 77,
      source_id: 42,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 42, ability: { targets: [], source_card_id: 7 }, source_name: "Ophiomancer" },
      },
    });
    const gameState = createGameState({ objects: {}, stack: [entry] });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(
      <>
        <StackEntry calloutOpen entry={entry} index={0} isTop isPending cardSize={{ width: 120, height: 168 }} />
        <button type="button">After the stack</button>
        <button type="button" tabIndex={1}>Earlier in tab order</button>
      </>,
    );
    await screen.findByRole("button", { name: /auto-pass/i });
    const tabbable = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
    const card = document.querySelector<HTMLElement>('[data-stack-entry="77"]')!;
    const callout = screen.getByTestId("stack-callout");
    const after = screen.getByRole("button", { name: "After the stack" });
    const inCard = [card, ...card.querySelectorAll<HTMLElement>(tabbable)];
    const inCallout = [...callout.querySelectorAll<HTMLElement>(tabbable)];
    const lastInCard = inCard[inCard.length - 1];
    const lastInCallout = inCallout[inCallout.length - 1];

    // The positive-index button follows `after` in the DOM but precedes the card in tab order.
    // From the card: Tab goes into the callout, then to the normal successor, not that button.
    act(() => lastInCard.focus());
    fireEvent.keyDown(lastInCard, { key: "Tab" });
    expect(document.activeElement).toBe(inCallout[0]);
    fireEvent.focusIn(inCallout[0], { relatedTarget: lastInCard });
    act(() => lastInCallout.focus());
    fireEvent.keyDown(lastInCallout, { key: "Tab" });
    expect(document.activeElement).toBe(after);

    // From the page's last control: the browser moves focus on, so nothing is intercepted.
    act(() => lastInCallout.focus());
    fireEvent.focusIn(lastInCallout, { relatedTarget: after });
    expect(fireEvent.keyDown(lastInCallout, { key: "Tab" })).toBe(true);
    expect(document.activeElement).toBe(lastInCallout);
    rects.mockRestore();
  });

  // A row hidden while its card flies (the flight veil hides it with visibility) cannot take
  // focus, so Tab out of the bubble skips it, as the browser's own Tab would.
  it("skips a row hidden by a card flight when Tab leaves the callout", async () => {
    const rects = vi.spyOn(Element.prototype, "getClientRects").mockReturnValue({ length: 1 } as DOMRectList);
    const entry: StackEntryType = buildStackEntry({
      id: 77,
      source_id: 42,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 42, ability: { targets: [], source_card_id: 7 }, source_name: "Ophiomancer" },
      },
    });
    const gameState = createGameState({ objects: {}, stack: [entry] });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(
      <>
        <StackEntry calloutOpen entry={entry} index={0} isTop isPending cardSize={{ width: 120, height: 168 }} />
        <div style={{ visibility: "hidden" }}>
          <button type="button">Veiled row</button>
        </div>
        <button type="button">After the stack</button>
      </>,
    );
    await screen.findByRole("button", { name: /auto-pass/i });
    const tabbable = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
    const card = document.querySelector<HTMLElement>('[data-stack-entry="77"]')!;
    const callout = screen.getByTestId("stack-callout");
    const inCard = [card, ...card.querySelectorAll<HTMLElement>(tabbable)];
    const inCallout = [...callout.querySelectorAll<HTMLElement>(tabbable)];
    const lastInCard = inCard[inCard.length - 1];
    const lastInCallout = inCallout[inCallout.length - 1];

    act(() => lastInCard.focus());
    fireEvent.keyDown(lastInCard, { key: "Tab" });
    // Reach guard: the bridge took focus into the callout.
    expect(document.activeElement).toBe(inCallout[0]);
    fireEvent.focusIn(inCallout[0], { relatedTarget: lastInCard });
    act(() => lastInCallout.focus());
    fireEvent.keyDown(lastInCallout, { key: "Tab" });
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "After the stack" }));
    rects.mockRestore();
  });

  // An ability's text longer than its 40vh cap scrolls, so the keyboard must reach it: the
  // card's Tab bridge stops on the text before the bubble's controls, and only when it
  // overflows (short text adds no tab stop).
  it("puts overflowing ability text in the Tab bridge, before the bubble's controls", async () => {
    const rects = vi.spyOn(Element.prototype, "getClientRects").mockReturnValue({ length: 1 } as DOMRectList);
    let overflowing = true;
    const scrollHeight = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(function (this: HTMLElement) {
      return this.dataset.testid === "stack-callout-description" && overflowing ? 900 : 0;
    });
    const clientHeight = vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) {
      return this.dataset.testid === "stack-callout-description" ? 300 : 0;
    });
    try {
      const longText = Array.from({ length: 40 }, (_, line) => `Line ${line + 1} of the ability.`).join("\n");
      const entry: StackEntryType = buildStackEntry({
        id: 78,
        source_id: 43,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 43, ability: { targets: [], source_card_id: 8 }, source_name: "Ophiomancer", description: longText },
        },
      });
      const gameState = createGameState({ objects: {}, stack: [entry] });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      const view = render(
        <StackEntry calloutOpen entry={entry} index={0} isTop isPending cardSize={{ width: 120, height: 168 }} />,
      );
      await screen.findByRole("button", { name: /auto-pass/i });
      const description = screen.getByTestId("stack-callout-description");
      expect(description).toHaveAttribute("tabindex", "0");
      expect(description).toHaveTextContent("Line 40 of the ability.");
      const card = document.querySelector<HTMLElement>('[data-stack-entry="78"]')!;
      const tabbable = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
      const inCard = [card, ...card.querySelectorAll<HTMLElement>(tabbable)];
      const lastInCard = inCard[inCard.length - 1];
      act(() => lastInCard.focus());
      fireEvent.keyDown(lastInCard, { key: "Tab" });
      expect(document.activeElement).toBe(description);

      // Text that fits adds no tab stop.
      overflowing = false;
      view.rerender(<StackEntry calloutOpen entry={{ ...entry }} index={0} isTop isPending cardSize={{ width: 120, height: 170 }} />);
      await vi.waitFor(() => expect(screen.getByTestId("stack-callout-description")).not.toHaveAttribute("tabindex"));
    } finally {
      rects.mockRestore();
      scrollHeight.mockRestore();
      clientHeight.mockRestore();
    }
  });

  // A board shorter than the bubble caps the bubble's content, which then scrolls: the card's
  // Tab bridge stops on that content first, before its text and controls.
  it("puts a bubble capped by a short board in the Tab bridge, before its controls", async () => {
    const rects = vi.spyOn(Element.prototype, "getClientRects").mockReturnValue({ length: 1 } as DOMRectList);
    // Far taller than the screen, so no board holds it.
    const offsetHeight = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
      return this.dataset.testid === "stack-callout" ? 5000 : 0;
    });
    try {
      const entry: StackEntryType = buildStackEntry({
        id: 79,
        source_id: 44,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 44, ability: { targets: [], source_card_id: 8 }, source_name: "Ophiomancer", description: "At the beginning of each upkeep, if you control no Snakes, create a 1/1 black Snake creature token with deathtouch." },
        },
      });
      const gameState = createGameState({ objects: {}, stack: [entry] });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      render(<StackEntry calloutOpen entry={entry} index={0} isTop isPending cardSize={{ width: 120, height: 168 }} />);
      await screen.findByRole("button", { name: /auto-pass/i });
      const content = await screen.findByTestId("stack-callout-content");
      await vi.waitFor(() => expect(content).toHaveAttribute("tabindex", "0"));
      expect(content.style.maxHeight).not.toBe("");
      expect(screen.getByTestId("stack-callout-description")).not.toHaveAttribute("tabindex");
      const card = document.querySelector<HTMLElement>('[data-stack-entry="79"]')!;
      const tabbable = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
      const inCard = [card, ...card.querySelectorAll<HTMLElement>(tabbable)];
      const lastInCard = inCard[inCard.length - 1];
      act(() => lastInCard.focus());
      fireEvent.keyDown(lastInCard, { key: "Tab" });
      expect(document.activeElement).toBe(content);
    } finally {
      rects.mockRestore();
      offsetHeight.mockRestore();
    }
  });

  it("labels a sourceless rule ability with the engine's name and invents nothing", () => {
    // CR 113.7 defines an ability's source; the rules for these engine-modeled
    // inherent abilities (CR 726.2 monarch, CR 727.2 initiative, CR 729.1 rad
    // counters, CR 702.179d speed) give them none. CR 113.8 instead defines an
    // ability's controller, and CR 901.8 separately does the same for
    // Planechase's planeswalking ability. `objects` holds nothing for this
    // entry, so the name has to come off the wire — this line used to fall
    // through to a literal "Unknown", which is game-facing text no rule produces.
    const entry: StackEntryType = buildStackEntry({
      id: 91,
      source_id: 0,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 0, ability: { targets: [] }, source_name: "Start your engines!" },
      },
    });
    const gameState = createGameState({ objects: {}, stack: [entry] });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(
      <StackEntry entry={entry} index={0} isTop isPending cardSize={{ width: 120, height: 168 }} />,
    );

    // Asserted on the image's alt text, not on rendered copy: the file-level
    // `useCardImage` mock always hands back a src, so this entry takes the
    // `<img>` branch and `sourceName` surfaces as `alt`. Same variable either
    // way — the `CardArtFallback` branch feeds it the identical string.
    expect(screen.getByAltText("Start your engines!")).toBeInTheDocument();
    expect(screen.queryByAltText("Unknown")).not.toBeInTheDocument();
  });

  it("shows the engine-authored revealed card names for its own entry only", async () => {
    // CR 701.20a: the card stays revealed while this trigger is on the stack.
    // The engine publishes its name keyed by stack entry; the chip renders it.
    const entry: StackEntryType = buildStackEntry({
      id: 93,
      source_id: 0,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
      },
    });
    const other: StackEntryType = buildStackEntry({
      id: 94,
      source_id: 0,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
      },
    });
    const gameState = createGameState({
      objects: {},
      stack: [entry, other],
      derived: { stack_revealed_cards: { "93": ["Three Drop"] } },
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    const { rerender } = render(
      <StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />,
    );
    // The bubble is drawn in its board once its card is in, a frame after the card mounts.
    expect(await screen.findByTestId("stack-revealed-cards")).toHaveTextContent("Revealed: Three Drop");

    rerender(<StackEntry calloutOpen entry={other} index={1} isTop={false} cardSize={{ width: 120, height: 168 }} />);
    expect(screen.queryByTestId("stack-revealed-cards")).not.toBeInTheDocument();
  });

  it("invents no name when the wire carries none", () => {
    // The row above cannot reach the deleted `|| "Unknown"` literal: it supplies
    // a `source_name`, so the fallback chain short-circuits before the last
    // term. This row is the one that exercises it — an entry with no source
    // object AND no name, which is exactly the wire shape that produced the
    // reported blank "Unknown" card.
    //
    // An empty label is the honest answer here. Inventing game-facing text is
    // not the display layer's call, and the engine-side guard is what should
    // fail if a name ever goes missing again.
    const entry: StackEntryType = buildStackEntry({
      id: 92,
      source_id: 0,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 0, ability: { targets: [] }, source_name: "" },
      },
    });
    const gameState = createGameState({ objects: {}, stack: [entry] });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(
      <StackEntry entry={entry} index={0} isTop isPending cardSize={{ width: 120, height: 168 }} />,
    );

    expect(screen.queryByAltText("Unknown")).not.toBeInTheDocument();
  });

  it("shows a discoverable yield button on a triggered ability and opens the menu on tap", async () => {
    const entry: StackEntryType = buildStackEntry({
      id: 88,
      source_id: 50,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: {
          source_id: 50,
          ability: { targets: [], source_card_id: 9 },
          source_name: "Bloodghast",
        },
      },
    });
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObject({ id: 50, card_id: 9, name: "Bloodghast", zone: "Stack" }),
      ),
      stack: [entry],
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(<StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);

    // Discoverable: the control is present with no hidden gesture, and the menu
    // stays closed until the button is tapped.
    const button = await screen.findByRole("button", { name: /auto-pass/i });
    expect(screen.queryByText("Only this one")).not.toBeInTheDocument();

    fireEvent.click(button);

    expect(screen.getByText("Only this one")).toBeInTheDocument();
    expect(screen.getByText("All copies")).toBeInTheDocument();
  });

  it("dispatches a scoped SetPriorityYield when a menu option is chosen", async () => {
    const entry: StackEntryType = buildStackEntry({
      id: 88,
      source_id: 50,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: {
          source_id: 50,
          ability: { targets: [], source_card_id: 9 },
          source_name: "Bloodghast",
        },
      },
    });
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObject({ id: 50, card_id: 9, name: "Bloodghast", zone: "Stack" }),
      ),
      stack: [entry],
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(<StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);

    fireEvent.click(await screen.findByRole("button", { name: /auto-pass/i }));

    // Realistic pointer sequence: pointerdown fires PopoverMenu's window-level
    // outside-click listener BEFORE the click. If that listener wrongly treats a
    // menu-internal press as "outside" and closes the menu, the option unmounts
    // and its onClick never runs — the exact "pressing does nothing" symptom.
    const option = screen.getByText("All copies");
    fireEvent.pointerDown(option);
    expect(screen.getByText("All copies")).toBeInTheDocument(); // menu stayed open
    fireEvent.click(option);

    expect(dispatchActionMock).toHaveBeenCalledWith({
      type: "SetPriorityYield",
      data: { op: { type: "Add", data: { source_id: 50, scope: "AllCopies" } } },
    });

    // Observable behavior, not just that the handler ran: choosing an option
    // dismisses the menu. (The dispatch firing is necessary but not sufficient —
    // "the menu stays open" is a distinct, user-visible failure.)
    expect(screen.queryByText("All copies")).not.toBeInTheDocument();
  });

  it("does not render the yield button on a spell entry", () => {
    const entry: StackEntryType = buildStackEntry({
      id: 99,
      source_id: 60,
      controller: 0,
      kind: { type: "Spell", data: { card_id: 3, actual_mana_spent: 0 } },
    });
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObject({ id: 60, card_id: 3, name: "Lightning Bolt", zone: "Stack" }),
      ),
      stack: [entry],
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(<StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);

    expect(screen.queryByRole("button", { name: /auto-pass/i })).not.toBeInTheDocument();
  });

  it("renders engine-authored repeated spell mode labels and hides empty or nonspell labels", () => {
    const spell: StackEntryType = buildStackEntry({
      id: 100,
      source_id: 70,
      controller: 0,
      kind: { type: "Spell", data: { card_id: 4, actual_mana_spent: 0 } },
    });
    const trigger: StackEntryType = buildStackEntry({
      id: 101,
      source_id: 70,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 70, ability: { targets: [] }, source_name: "Brotherhood's End" },
      },
    });
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObject({ id: 70, card_id: 4, name: "Brotherhood's End", zone: "Stack" }),
      ),
      stack: [spell],
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    const details = {
      source_name: "Brotherhood's End",
      kind_label: "Spell",
      selected_mode_labels: ["~ deals 3 damage.", "~ deals 3 damage."],
    };

    const { rerender } = render(
      <StackEntry entry={spell} index={0} isTop cardSize={{ width: 120, height: 168 }} details={details} />,
    );
    const selectedModes = screen.getByRole("region", { name: "Selected modes" });
    expect(selectedModes).toBeInTheDocument();
    expect(screen.getAllByRole("listitem")).toHaveLength(2);
    expect(screen.getAllByText("Brotherhood's End deals 3 damage.")).toHaveLength(2);

    rerender(
      <StackEntry calloutOpen entry={trigger} index={0} isTop cardSize={{ width: 120, height: 168 }} details={details} />,
    );
    expect(screen.queryByRole("region", { name: "Selected modes" })).not.toBeInTheDocument();

    rerender(
      <StackEntry
        entry={spell}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
        details={{ ...details, selected_mode_labels: [] }}
      />,
    );
    expect(screen.queryByRole("region", { name: "Selected modes" })).not.toBeInTheDocument();
  });

  // Issue #4711: the warning already shows on hand and battlefield cards via
  // CardImage; a spell matters most while it is on the stack about to resolve,
  // and that was the one surface that skipped it.
  it("surfaces the unimplemented-mechanics warning for a spell on the stack", () => {
    const entry: StackEntryType = buildStackEntry({
      id: 77,
      source_id: 50,
      controller: 0,
      kind: { type: "Spell", data: { card_id: 9, actual_mana_spent: 0 } },
    });
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObject({
          id: 50,
          card_id: 9,
          name: "Bloodghast",
          zone: "Stack",
          unimplemented_mechanics: ["cascade"],
        }),
      ),
      stack: [entry],
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);

    const badge = screen.getByTestId("unimplemented-mechanics-badge");
    expect(badge).toBeInTheDocument();
    expect(badge).toHaveAttribute("title", "Unimplemented: cascade");
  });

  it("shows the paid colors spent with the right plural for one and two", () => {
    const entry: StackEntryType = buildStackEntry({
      id: 79,
      source_id: 52,
      controller: 0,
      kind: { type: "Spell", data: { card_id: 9, actual_mana_spent: 0 } },
    });
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObject({ id: 52, card_id: 9, name: "Prismatic Ending", zone: "Stack" }),
      ),
      stack: [entry],
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    const details = { source_name: "Prismatic Ending", kind_label: "Spell" };
    const { rerender } = render(
      <StackEntry
        entry={entry}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
        details={{ ...details, paid: [{ type: "ColorsSpent", data: { distinct: 1 } }] }}
      />,
    );

    expect(screen.getByTestId("stack-paid-chip")).toHaveTextContent("1 color");
    expect(screen.getByTestId("stack-paid-chip")).not.toHaveTextContent("1 colors");

    rerender(
      <StackEntry
        entry={entry}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
        details={{ ...details, paid: [{ type: "ColorsSpent", data: { distinct: 2 } }] }}
      />,
    );
    expect(screen.getByTestId("stack-paid-chip")).toHaveTextContent("2 colors");
  });

  it("shows no warning for a fully-supported spell on the stack", () => {
    // Discriminating guard: without it the test above would still pass if the
    // badge were rendered unconditionally for every stack entry.
    const entry: StackEntryType = buildStackEntry({
      id: 78,
      source_id: 51,
      controller: 0,
      kind: { type: "Spell", data: { card_id: 9, actual_mana_spent: 0 } },
    });
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObject({ id: 51, card_id: 9, name: "Grizzly Bears", zone: "Stack" }),
      ),
      stack: [entry],
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);

    expect(screen.queryByTestId("unimplemented-mechanics-badge")).not.toBeInTheDocument();
  });

  // V11 (plan-r6 §Verification Matrix): the display must show the LIVE
  // controller (CR 112.2 + CR 613.1b), not the by-default `entry.controller`,
  // and it must do so per entry — `group_key` is not extended to carry it.
  describe("live controller chrome", () => {
    it("follows details.controller rather than the by-default entry.controller", () => {
      // entry.controller stays the CR 112.2 by-default caster (self, seat 0);
      // details.controller is the engine's LIVE answer (the opponent, after a
      // steal) — the two are deliberately made to disagree so the assertion
      // below can only pass if the chrome reads `details`.
      const entry: StackEntryType = buildStackEntry({
        id: 77,
        source_id: 42,
        controller: 0,
        kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
      });
      const gameState = createGameState({
        objects: buildObjectMap(
          buildGameObject({ id: 42, card_id: 1, name: "Stolen Spell", zone: "Stack" }),
        ),
        stack: [entry],
      });

      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });

      render(
        <StackEntry
          entry={entry}
          index={0}
          isTop
          cardSize={{ width: 120, height: 168 }}
          details={{
            source_name: "Stolen Spell",
            kind_label: "Spell",
            controller: 1,
          }}
        />,
      );

      // The engine's live controller wins over the original caster.
      expect(screen.getByRole("button", { name: "Opp 2" })).toBeInTheDocument();
      expect(screen.queryByTitle("You")).not.toBeInTheDocument();
    });

    it("falls back to entry.controller when details is absent, never to seat 0", () => {
      // HOSTILE: `details` absent must not crash and must not silently
      // default to PlayerId(0) — this is exactly why the TS field is optional.
      const entry: StackEntryType = buildStackEntry({
        id: 78,
        source_id: 43,
        controller: 1,
        kind: { type: "Spell", data: { card_id: 2, actual_mana_spent: 0 } },
      });
      const gameState = createGameState({
        objects: buildObjectMap(
          buildGameObject({ id: 43, card_id: 2, name: "Opponent Spell", zone: "Stack" }),
        ),
        stack: [entry],
      });

      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });

      render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);

      expect(screen.getByRole("button", { name: "Opp 2" })).toBeInTheDocument();
    });
  });

  // The stack must be a click surface for EVERY engine prompt whose legal set can
  // name a stack object, not just the two variants this component used to
  // hand-roll. `getWaitingForObjectChoiceIds` is the single authority; these rows
  // assert shapes, never card names, so they cover the class rather than a card.
  describe("stack entry targeting", () => {
    const CARD_SIZE = { width: 120, height: 168 };
    const ENTRY_ID = 162;
    const SOURCE_ID = 199;

    // `handleClick` inspects `entry.source_id`, not `entry.id`, so the two are
    // pinned to distinct values: an assertion on 199 also catches a regression
    // that swapped the call to `inspectObject(entry.id)`.
    const buildEntry = () =>
      buildStackEntry({ id: ENTRY_ID, source_id: SOURCE_ID, controller: 1 });

    const node = () => document.querySelector(`[data-stack-entry="${ENTRY_ID}"]`)!;
    // The ring class lives on the inner sized card div, not the motion wrapper.
    const ringHost = () => node().querySelector("div.overflow-hidden")!;

    const mount = (entry: StackEntryType, waitingFor: GameState["waiting_for"]) => {
      const gameState = createGameState({ stack: [entry], waiting_for: waitingFor });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      render(<StackEntry entry={entry} index={0} isTop cardSize={CARD_SIZE} />);
    };

    const objectSlot = () =>
      buildCopyTargetSlot({ legal_alternatives: [{ Object: ENTRY_ID }] });

    // Row 1 — the reported defect. A copy's only legal new target is a spell on
    // the stack (CR 707.10c "may choose new targets for the copy"). Before the
    // fix nothing on the stack was clickable and the prompt had no cancel, so
    // the game soft-locked.
    it("lights a stack entry the engine offers as a copy's new target and dispatches the choice", () => {
      const entry = buildEntry();
      mount(
        entry,
        copyRetargetWaitingForFactory.withData({ target_slots: [objectSlot()] }).build(),
      );

      expect(ringHost().className).toContain("ring-cyan-300");

      fireEvent.click(node());

      expect(dispatchActionMock).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Object: ENTRY_ID } },
      });
    });

    it("uses a compact representative's exact legal member for membership and dispatch", () => {
      const entry = buildEntry();
      const legalMemberId = ENTRY_ID + 1;
      const waitingFor = copyTargetChoiceWaitingForFactory
        .withData({ valid_targets: [legalMemberId] })
        .build();
      const gameState = createGameState({ stack: [entry], waiting_for: waitingFor });
      act(() => {
        useGameStore.setState({ gameState, waitingFor });
      });

      render(
        <StackEntry
          entry={entry}
          choiceObjectId={legalMemberId}
          index={0}
          isTop
          cardSize={CARD_SIZE}
        />,
      );

      expect(ringHost().className).toContain("ring-cyan-300");
      fireEvent.click(node());
      expect(dispatchActionMock).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Object: legalMemberId } },
      });
    });

    // Row 2 — paired reach-guard for rows 1/3/4: without it, a change that lit
    // every stack entry unconditionally would pass all three positives. The
    // prompt is addressed to the other seat, so this seat neither glows nor
    // dispatches, and the click falls through to plain inspect.
    it("leaves a stack entry inert when the engine is asking a different seat to choose", () => {
      const entry = buildEntry();
      const legalMemberId = ENTRY_ID + 1;
      const waitingFor = copyTargetChoiceWaitingForFactory
        .forPlayer(1)
        .withData({ valid_targets: [legalMemberId] })
        .build();
      const gameState = createGameState({ stack: [entry], waiting_for: waitingFor });
      act(() => {
        useGameStore.setState({ gameState, waitingFor });
      });
      render(
        <StackEntry
          entry={entry}
          choiceObjectId={legalMemberId}
          index={0}
          isTop
          cardSize={CARD_SIZE}
        />,
      );

      expect(ringHost().className).not.toContain("ring-cyan-300");

      fireEvent.click(node());

      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(useUiStore.getState().inspectedObjectId).toBe(SOURCE_ID);
    });

    // Row 3 — behavior preservation: plain target announcement (CR 601.2c) kept
    // working through the rewrite.
    it("keeps lighting a stack entry named by an ordinary target selection", () => {
      const entry = buildEntry();
      mount(
        entry,
        targetSelectionWaitingForFactory
          .withData({
            selection: buildTargetSelectionProgress({
              current_legal_targets: [{ Object: ENTRY_ID }],
            }),
          })
          .build(),
      );

      expect(ringHost().className).toContain("ring-cyan-300");

      fireEvent.click(node());

      expect(dispatchActionMock).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Object: ENTRY_ID } },
      });
    });

    it.each([
      [
        "trigger target selection",
        triggerTargetSelectionWaitingForFactory
          .withData({
            selection: buildTargetSelectionProgress({
              current_legal_targets: [{ Object: ENTRY_ID }],
            }),
          })
          .build(),
      ],
      [
        "copy target choice",
        copyTargetChoiceWaitingForFactory.withData({ valid_targets: [ENTRY_ID] }).build(),
      ],
      [
        "explore choice",
        exploreChoiceWaitingForFactory.withData({ choosable: [ENTRY_ID] }).build(),
      ],
      [
        "populate choice",
        populateChoiceWaitingForFactory.withData({ valid_tokens: [ENTRY_ID] }).build(),
      ],
      [
        "return-as-Aura target choice",
        returnAsAuraTargetWaitingForFactory
          .withData({ legal_targets: [{ Object: ENTRY_ID }] })
          .build(),
      ],
    ] as const)("lights and dispatches every remaining stack-capable selector: %s", (_name, waitingFor) => {
      const entry = buildEntry();
      mount(entry, waitingFor);

      expect(ringHost().className).toContain("ring-cyan-300");
      fireEvent.click(node());
      expect(dispatchActionMock).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Object: ENTRY_ID } },
      });
    });

    // Row 4 — behavior preservation: CR 115.7 single-target retarget (Bolt Bend
    // redirecting onto a counterspell) is still board-resolved.
    it("keeps lighting a stack entry named by a single-target retarget", () => {
      const entry = buildEntry();
      mount(
        entry,
        retargetChoiceWaitingForFactory
          .withData({ legal_new_targets: [{ Object: ENTRY_ID }] })
          .build(),
      );

      expect(ringHost().className).toContain("ring-cyan-300");

      fireEvent.click(node());

      expect(dispatchActionMock).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Object: ENTRY_ID } },
      });
    });

    // Row 5 — hostile: an `All`-scope retarget stays modal-resolved. Guards the
    // selector's `scope` narrowing, which the deleted inline block also had.
    it("does not light a stack entry for an all-scope retarget, which stays modal", () => {
      const entry = buildEntry();
      mount(
        entry,
        retargetChoiceWaitingForFactory
          .withData({
            scope: { type: "All" },
            legal_new_targets: [{ Object: ENTRY_ID }],
          })
          .build(),
      );

      expect(ringHost().className).not.toContain("ring-cyan-300");
    });

    // Row 6 — hostile: a prompt that names no objects at all. Paired guard for
    // the non-target click path; the `beforeEach` uiStore reset is what makes
    // this discriminate its own click rather than inheriting row 2's value.
    it("falls back to inspect when the current prompt names no objects", () => {
      const entry = buildEntry();
      const choiceObjectId = ENTRY_ID + 1;
      const waitingFor = buildPriorityWaitingFor();
      const gameState = createGameState({ stack: [entry], waiting_for: waitingFor });
      act(() => {
        useGameStore.setState({ gameState, waitingFor });
      });
      render(
        <StackEntry
          entry={entry}
          choiceObjectId={choiceObjectId}
          index={0}
          isTop
          cardSize={CARD_SIZE}
        />,
      );

      expect(ringHost().className).not.toContain("ring-cyan-300");

      fireEvent.click(node());

      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(useUiStore.getState().inspectedObjectId).toBe(SOURCE_ID);
    });

    // Row 7 — prompt lifecycle. At least one of this component's two prompt
    // observers must read the store's live `waitingFor` rather than the
    // snapshot's `gameState.waiting_for`, or a resolved prompt keeps glowing.
    it("drops the targeting glow when the live prompt ends, even while the snapshot still carries it", () => {
      const entry = buildEntry();
      mount(
        entry,
        targetSelectionWaitingForFactory
          .withData({
            selection: buildTargetSelectionProgress({
              current_legal_targets: [{ Object: ENTRY_ID }],
            }),
          })
          .build(),
      );

      // Reach-guard: this fixture really does glow, so the assertion below is
      // measuring the lifecycle and not a prompt that never lit up.
      expect(ringHost().className).toContain("ring-cyan-300");

      act(() => {
        useGameStore.setState({ waitingFor: { type: "GameOver", data: { winner: 0 } } });
      });

      expect(ringHost().className).not.toContain("ring-cyan-300");
      // Non-vacuity: the snapshot deliberately still holds the old prompt, so
      // the two fields have genuinely diverged and the glow followed the live one.
      expect(useGameStore.getState().gameState?.waiting_for?.type).toBe("TargetSelection");
    });
  });

  describe("flight veil", () => {
    const ENTRY_ID = 77;
    const entry = buildStackEntry({ id: ENTRY_ID, source_id: ENTRY_ID });
    const cardSize = { width: 120, height: 168 };

    function entryNode() {
      return document.querySelector<HTMLElement>(`[data-stack-entry="${ENTRY_ID}"]`);
    }

    beforeEach(() => {
      useAnimationStore.getState().clearQueue();
    });

    afterEach(() => {
      useAnimationStore.getState().clearQueue();
    });

    it("mounts hidden with no entrance, keeping its positioning, when already flight-veiled", () => {
      useAnimationStore.getState().veilFlight(ENTRY_ID);

      render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} style={{ zIndex: 3 }} />);

      expect(entryNode()!.style.visibility).toBe("hidden");
      expect(entryNode()!.style.opacity).toBe("1");
      expect(entryNode()!.style.zIndex).toBe("3");
    });

    it("keeps today's entrance when it mounts unveiled", () => {
      render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} />);

      expect(entryNode()!.style.opacity).toBe("0");
      expect(entryNode()!.style.transform).toBe("translateX(30px) scale(0.9)");
      expect(entryNode()!.style.visibility).toBe("");
    });

    it("shows without replaying the entrance once the flight releases it", () => {
      useAnimationStore.getState().veilFlight(ENTRY_ID);
      render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} />);

      act(() => useAnimationStore.getState().unveilFlight(ENTRY_ID));

      expect(entryNode()!.style.visibility).toBe("");
      expect(entryNode()!.style.opacity).toBe("1");
    });

    it("stays hidden through an exit that began while veiled", () => {
      function Host({ show }: { show: boolean }) {
        return (
          <AnimatePresence>
            {show && <StackEntry key={ENTRY_ID} entry={entry} index={0} isTop cardSize={cardSize} />}
          </AnimatePresence>
        );
      }
      useAnimationStore.getState().veilFlight(ENTRY_ID);
      const { rerender } = render(<Host show />);

      rerender(<Host show={false} />);
      act(() => useAnimationStore.getState().unveilFlight(ENTRY_ID));

      // Still mounted: the exit animation is running.
      expect(entryNode()).not.toBeNull();
      expect(entryNode()!.style.visibility).toBe("hidden");
    });

    it("stays hidden through a departing panel's exit after the flight unveils", () => {
      function Host({ leaving }: { leaving: boolean }) {
        return (
          <StackPanelLeavingContext.Provider value={leaving}>
            <StackEntry key={ENTRY_ID} entry={entry} index={0} isTop cardSize={cardSize} />
          </StackPanelLeavingContext.Provider>
        );
      }
      useAnimationStore.getState().veilFlight(ENTRY_ID);
      const { rerender } = render(<Host leaving={false} />);

      rerender(<Host leaving />);
      act(() => useAnimationStore.getState().unveilFlight(ENTRY_ID));

      expect(entryNode()).not.toBeNull();
      expect(entryNode()!.style.visibility).toBe("hidden");
    });

    it("keeps a coalesced representative visible while a covered member flies", () => {
      useAnimationStore.getState().veilFlight(78);

      render(
        <StackEntry
          entry={entry}
          groupedObjectIds={[ENTRY_ID, 78]}
          index={0}
          isTop
          cardSize={cardSize}
        />,
      );

      expect(entryNode()).toHaveAttribute("data-grouped-ids", "77 78");
      expect(entryNode()!.style.visibility).toBe("");
    });
  });

  it("shows the yield bell to both seated and knocked-out players and hides it from a watcher", async () => {
    const source = buildGameObject({
      id: 50, card_id: 9, owner: 1, controller: 1, name: "Elvish Visionary",
      zone: "Battlefield", power: 1, toughness: 1, base_power: 1, base_toughness: 1,
      card_types: { core_types: ["Creature"], subtypes: ["Elf", "Shaman"], supertypes: [] },
      mana_cost: { type: "Cost", shards: ["Green"], generic: 1 }, color: ["Green"], base_color: ["Green"],
    });
    const entry = buildStackEntry({
      id: 88,
      source_id: source.id,
      controller: 1,
      kind: {
        type: "TriggeredAbility",
        data: {
          source_id: source.id,
          ability: { targets: [], source_card_id: source.card_id },
          source_name: source.name,
          description: "When this creature enters, draw a card.",
        },
      },
    });
    const gameState = createGameState({
      players: [buildPlayer({ id: 0 }), buildPlayer({ id: 1 }), buildPlayer({ id: 2 })],
      seat_order: [0, 1, 2],
      format_config: buildFormatConfig({ format: "FreeForAll", max_players: 6 }),
      battlefield: [source.id], objects: buildObjectMap(source), stack: [entry],
      active_player: 1, priority_player: 1,
      waiting_for: buildPriorityWaitingFor({ data: { player: 1 } }),
    });
    const previous = useMultiplayerStore.getState();
    const mountFor = (mode: "online" | "spectate", eliminated: boolean) => {
      const state = eliminated ? {
        ...gameState,
        players: [buildPlayer({ id: 0, life: 0, is_eliminated: true }), ...gameState.players.slice(1)],
        eliminated_players: [0],
      } : gameState;
      act(() => {
        useMultiplayerStore.setState({
          activePlayerId: mode === "spectate" ? SPECTATOR_PLAYER_ID : 0,
          isSpectator: eliminated || mode === "spectate",
        });
        useGameStore.setState({ gameState: state, waitingFor: state.waiting_for, gameMode: mode });
      });
      return render(<StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />);
    };
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return this.dataset.stackEntry === String(entry.id)
        ? new DOMRect(500, 60, 120, 168)
        : originalRect.call(this);
    });
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
      return this.dataset.testid === "stack-callout" ? 180 : 0;
    });
    const placedCallout = async () => {
      const callout = await screen.findByTestId("stack-callout");
      // Placement controls visibility independently of the entrance animation.
      await waitFor(() => expect(callout.style.visibility).toBe("visible"));
      return within(callout);
    };
    try {
      for (const eliminated of [false, true]) {
        const player = mountFor("online", eliminated);
        expect((await placedCallout()).getByRole("button", { name: "Auto-pass this trigger" })).toBeInTheDocument();
        player.unmount();
      }
      mountFor("spectate", false);
      expect((await placedCallout()).queryByRole("button", { name: "Auto-pass this trigger" })).not.toBeInTheDocument();
    } finally {
      cleanup();
      rect.mockRestore();
      height.mockRestore();
      useMultiplayerStore.setState({ activePlayerId: previous.activePlayerId, isSpectator: previous.isSpectator });
      useGameStore.setState({ gameMode: null });
    }
  });

  describe("own-seat display names", () => {
    const cardSize = { width: 120, height: 168 };

    afterEach(() => {
      useGameStore.setState({ gameMode: null });
      useMultiplayerStore.setState({ playerNames: new Map() });
    });

    const controllerEntry = () => buildStackEntry({
      id: 77,
      source_id: 42,
      controller: 0,
      kind: {
        type: "Spell",
        data: { card_id: 1, actual_mana_spent: 1, ability: { targets: [{ Player: 0 }] } },
      },
    });

    const bolt = buildGameObject({
      id: 42, card_id: 1, name: "Lightning Bolt", zone: "Stack", entered_battlefield_turn: null,
      card_types: { core_types: ["Instant"], subtypes: [], supertypes: [] },
      mana_cost: { type: "Cost", shards: ["Red"], generic: 0 }, color: ["Red"], base_color: ["Red"],
    });
    const mountController = (gameMode: "ai" | "spectate") => {
      const entry = controllerEntry();
      const gameState = createGameState({
        objects: buildObjectMap(bolt),
        stack: [entry],
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, gameMode });
      });
      render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} />);
    };

    it("shows only the first context without targets and skips obsolete rows", () => {
      const entry = controllerEntry();
      const gameState = createGameState({ objects: buildObjectMap(bolt), stack: [entry] });
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, gameMode: "spectate" });
      useMultiplayerStore.setState({ playerNames: new Map([[0, "Ada"]]) });
      const details: StackEntryDisplay = {
        source_name: bolt.name, kind_label: "Spell", trigger_context: [
          { event: { type: "SpellCast", data: { spell: "Opt" } }, player: 0 },
          { event: { type: "SpellCast", data: { spell: "Consider" } }, player: 0 },
        ],
      };
      const row = (data: StackEntryDisplay) =>
        <StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={data} />;
      const view = render(row(details));
      expect(screen.getByTitle("\u2068Ada\u2069 cast Opt")).toBeInTheDocument();
      expect(screen.queryByTitle("\u2068Ada\u2069 cast Consider")).toBeNull();
      view.rerender(row({ ...details, targets: [{ target: { Player: 0 }, label: "Ada" }] }));
      expect(screen.queryByTitle("\u2068Ada\u2069 cast Opt")).toBeNull();
      const future = { event: { type: "Future" }, player: 0 } as never;
      view.rerender(row({ ...details, trigger_context: [future] }));
      expect(view.container.querySelector("span[title]")).toBeNull();
      view.rerender(row({ ...details, trigger_context: [future, ...details.trigger_context!] }));
      expect(screen.getByTitle("\u2068Ada\u2069 cast Opt").textContent).toBe("\u2068Ada\u2069 cast Opt");
      view.rerender(row({ ...details, trigger_context: [{ label: "legacy" } as never] }));
      expect(view.container.querySelector("span[title]")).toBeNull();
    });

    it("names the controller to a watcher instead of calling seat 0 You", () => {
      useMultiplayerStore.setState({ playerNames: new Map([[0, "Ada"], [1, "Grace"]]) });
      mountController("spectate");

      expect(screen.getByTestId("stack-controller-name")).toHaveAttribute("aria-label", "Ada");
      expect(screen.queryByTitle("You")).not.toBeInTheDocument();
    });

    it("falls back to the seat name for a watcher when the controller has no lobby name", () => {
      mountController("spectate");

      expect(screen.getByTestId("stack-controller-name")).toHaveAttribute("aria-label", "Seat 1");
    });

    it("still calls the viewer's own controller You", () => {
      useMultiplayerStore.setState({ playerNames: new Map([[0, "Ada"], [1, "Grace"]]) });
      mountController("ai");

      expect(screen.getByTestId("stack-controller-name")).toHaveAttribute("aria-label", "You");
      expect(screen.queryByTitle("Ada")).not.toBeInTheDocument();
    });

    it("names both of Electrolyze's player targets to a watcher", () => {
      // Seat 0 cast Electrolyze at both players on turn 5, with its three lands tapped.
      const { entry, object, details } = projectedElectrolyze as unknown as {
        entry: StackEntryType;
        object: GameObject;
        details: StackEntryDisplay;
      };
      const lands = ["Island", "Mountain", "Mountain"].map((name, index) => buildGameObject({
        id: 10 + index, card_id: 10 + index, name, zone: "Battlefield", tapped: true,
        card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
        entered_battlefield_turn: [1, 3, 5][index],
      }));
      const gameState = createGameState({
        turn_number: 5,
        active_player: 0,
        objects: buildObjectMap(object, ...lands),
        battlefield: lands.map((land) => land.id),
        stack: [entry],
        derived: { stack_entry_details: { [entry.id]: details } },
      });
      useMultiplayerStore.setState({ playerNames: new Map([[0, "Ada"], [1, "Grace"]]) });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, gameMode: "spectate" });
      });
      render(
        <StackEntry
          entry={entry}
          index={0}
          isTop
          cardSize={cardSize}
          details={gameState.derived?.stack_entry_details?.[entry.id]}
        />,
      );

      expect(screen.getByTestId("stack-targets-chip")).toHaveTextContent("\u2192 Ada, Grace");
      expect(screen.queryByText(/You/)).not.toBeInTheDocument();
    });
  });
});
