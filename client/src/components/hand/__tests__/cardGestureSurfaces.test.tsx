/**
 * The four drag surfaces through their real components.
 *
 * Framer's pointer pipeline cannot be driven in happy-dom, so `motion.*` is
 * doubled by a plain element that captures the REAL handlers the component
 * passed down. Nothing else is doubled: the gesture hook, the release decision
 * and `dispatch.ts` all run for real, and the only engine boundary replaced is
 * the adapter (`buildEngineAdapterMock`). Assertions read that adapter, so a
 * gesture that sends twice or sends on a cancel is observable.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MotionGlobalConfig, type PanInfo } from "framer-motion";
import { createElement, forwardRef, useEffect, useRef, type ReactNode, type RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const dragDouble = vi.hoisted(() => {
  type Handler = (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;
  return {
    handlers: new Map<Element, {
      onDragStart?: Handler;
      onDrag?: Handler;
      onDragEnd?: Handler;
    }>(),
    motionProps: new Map<Element, {
      layout: unknown;
      transition: unknown;
      whileDrag: unknown;
      onHoverStart?: () => void;
      onHoverEnd?: () => void;
    }>(),
    reducedMotion: false,
    mobile: false,
    animate: vi.fn(async () => undefined),
    scope: { current: null as Element | null },
  };
});

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();

  const MOTION_ONLY = new Set([
    "initial", "animate", "exit", "whileHover", "whileTap", "whileDrag", "whileFocus",
    "whileInView", "transition", "layout", "layoutId", "layoutDependency", "drag",
    "dragConstraints", "dragElastic", "dragMomentum", "dragPropagation",
    "dragSnapToOrigin", "dragControls", "dragListener", "onDragStart", "onDrag", "onDragEnd",
    "onDirectionLock", "onDragTransitionEnd", "viewport", "transformTemplate",
    "custom", "inherit", "variants", "onAnimationComplete", "onHoverStart", "onHoverEnd",
  ]);

  /** Resolve MotionValues and drop transform shortcuts a plain element cannot render. */
  const resolveStyle = (style: unknown): Record<string, unknown> | undefined => {
    if (typeof style !== "object" || style === null) return undefined;
    const resolved: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(style)) {
      if (key === "x" || key === "y" || key === "scale" || key === "rotate") continue;
      const getter = value as { get?: () => unknown } | null;
      resolved[key] = typeof getter?.get === "function" ? getter.get() : value;
    }
    return resolved;
  };

  const make = (tag: string) => forwardRef<HTMLElement, Record<string, unknown>>(
    function MotionDouble(props, ref) {
      const { children, onDragStart, onDrag, onDragEnd, ...rest } = props;
      const { onHoverStart, onHoverEnd } = rest as { onHoverStart?: () => void; onHoverEnd?: () => void };
      const localRef = useRef<HTMLElement | null>(null);
      const style = resolveStyle(rest.style);
      const domProps: Record<string, unknown> = {};
      for (const [key, value] of Object.entries(rest)) {
        if (MOTION_ONLY.has(key) || key === "style") continue;
        domProps[key] = value;
      }
      // Refresh every render: the hook's callbacks can change identity, and the
      // test must call the handler the component is using right now.
      useEffect(() => {
        const element = localRef.current;
        if (element === null || typeof onDragEnd !== "function") return;
        const { layout, transition, whileDrag } = rest;
        dragDouble.motionProps.set(element, { layout, transition, whileDrag, onHoverStart, onHoverEnd });
        return () => { dragDouble.motionProps.delete(element); };
      });
      useEffect(() => {
        const element = localRef.current;
        if (element === null || typeof onDragEnd !== "function") return;
        dragDouble.handlers.set(element, {
          onDragStart: onDragStart as DragHandler | undefined,
          onDrag: onDrag as DragHandler | undefined,
          onDragEnd: onDragEnd as DragHandler,
        });
      }, [onDragStart, onDrag, onDragEnd]);
      return createElement(
        tag,
        {
          ...domProps,
          style,
          ref: (node: HTMLElement | null) => {
            localRef.current = node;
            if (typeof ref === "function") ref(node);
            else if (ref !== null) (ref as RefObject<HTMLElement | null>).current = node;
          },
        },
        children as ReactNode,
      );
    },
  );

  const componentFor = new Map<string, unknown>();
  const motion = new Proxy({}, {
    get: (_target, tag: string) => {
      let component = componentFor.get(tag);
      if (component === undefined) {
        component = make(tag);
        componentFor.set(tag, component);
      }
      return component;
    },
  }) as typeof actual.motion;

  return {
    ...actual,
    motion,
    useAnimate: () => [dragDouble.scope, dragDouble.animate],
    useReducedMotion: () => dragDouble.reducedMotion,
  };
});

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));

vi.mock("../../../hooks/useIsMobile.ts", () => ({ useIsMobile: () => dragDouble.mobile }));

vi.mock("../../../hooks/useEngineCardData.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../hooks/useEngineCardData.ts")>(),
  useLocalizedCardName: (name: string | null) => name,
}));

import { AdapterError, AdapterErrorCode, type CompanionInfo, type GameAction, type GameObject, type GameState } from "../../../adapter/types.ts";
import { CARD_CARRY_REFAN_DURATION_S } from "../../../animation/cardCarry.ts";
import { holdFlightVeil } from "../../../animation/presenters/flightVeilHold.ts";
import { UNPLAYABLE_ROSE_EDGE, UNPLAYABLE_ROSE_MS } from "../../../animation/unplayableCard.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { abandonPendingDispatches } from "../../../game/dispatch.ts";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress.ts";
import { useGameStore, nextGameSessionGeneration } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildCommanderGameObject, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { ZONE_THEME } from "../../../viewmodel/zoneAffordance.ts";
import { CommanderCastBurstLayer } from "../../animation/CommanderCastAffordance.tsx";
import { PermanentCard } from "../../board/PermanentCard.tsx";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { GameLogPanel } from "../../log/GameLogPanel.tsx";
import { CommanderCardZone } from "../../zone/CommanderCardZone.tsx";
import { CompanionFanCard } from "../CompanionFanCard.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

const HAND_CARD = 302;
const WING_CARD = 301;
const COMMANDER_ID = 101;

type DragHandler = (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;

const pan = (offset: { x: number; y: number }): PanInfo => ({
  point: { x: 500 + offset.x, y: 500 + offset.y },
  offset,
  delta: { x: 0, y: 0 },
  velocity: { x: 0, y: 0 },
}) as unknown as PanInfo;

const pointer = (type: string): MouseEvent | TouchEvent | PointerEvent =>
  ({ type, pointerId: 1 }) as unknown as PointerEvent;

function handlersFor(element: Element) {
  const handlers = dragDouble.handlers.get(element);
  if (handlers === undefined || handlers.onDragStart === undefined
    || handlers.onDrag === undefined || handlers.onDragEnd === undefined) {
    throw new Error("the surface registered no drag handlers");
  }
  return handlers as Required<typeof handlers>;
}

/** Lift, move to `offset`, release with `endType`. */
function drive(element: Element, offset: { x: number; y: number }, endType = "pointerup"): void {
  const handlers = handlersFor(element);
  act(() => handlers.onDragStart(pointer("pointerdown"), pan({ x: 0, y: 0 })));
  act(() => handlers.onDrag(pointer("pointermove"), pan(offset)));
  act(() => handlers.onDragEnd(pointer(endType), pan(offset)));
}

const contact = { pointerId: 1, isPrimary: true, button: 0, pointerType: "mouse" };

function cancelPress(element: Element) {
  fireEvent.pointerDown(element, contact);
  fireEvent.pointerDown(window, { pointerId: 2, isPrimary: false, pointerType: "touch" });
  fireEvent.pointerUp(element, contact);
}

function expectCancelledDoubleClickDoesNotCast(element: Element) {
  cancelPress(element);
  fireEvent.click(element, { detail: 2 });
  fireEvent.doubleClick(element, { detail: 2 });
  expect(adapter.submitAction).not.toHaveBeenCalled();
}

/** Let the release's async settlement finish. */
async function settle(): Promise<void> {
  await act(async () => {
    for (let i = 0; i < 8; i += 1) await Promise.resolve();
  });
}

/** A flicked card holds the preview back until its carry springs come to rest, and
 *  real springs take as long as the machine's frames do. A test about what the
 *  preview shows afterwards rests them in one frame instead, then waits for that. */
function restCarryAtOnce(): void {
  MotionGlobalConfig.skipAnimations = true;
}

/** Right after a flick, before any frame: the card's carry holds the preview. */
function expectCarryHeld(): void {
  expect(useUiStore.getState().cardCarrySettleOwners.size).toBeGreaterThan(0);
}

async function carryAtRest(): Promise<void> {
  await act(() => vi.waitFor(() => expect(useUiStore.getState().cardCarrySettleOwners.size).toBe(0)));
}

function castSpell(objectId: number): GameAction {
  return { type: "CastSpell", data: { object_id: objectId, card_id: 1, targets: [] } };
}

function suspendNextReturn() {
  let finish!: () => void;
  const animation = Object.assign(
    new Promise<undefined>((resolve) => { finish = () => resolve(undefined); }),
    { stop: () => finish() },
  );
  dragDouble.animate.mockReturnValueOnce(animation);
  return finish;
}

function suspendRefusalGlide(card: Element) {
  Object.defineProperty(card, "animate", {
    configurable: true,
    value: () => ({ finished: Promise.resolve(), cancel: () => {} }),
  });
  dragDouble.scope.current = card;
  return suspendNextReturn();
}

let adapter = buildEngineAdapterMock();

async function expectRefusalRose(card: Element) {
  let endGlide!: () => void;
  const glide = new Promise<undefined>((resolve) => { endGlide = () => resolve(undefined); });
  dragDouble.animate.mockReturnValueOnce(glide);
  Object.defineProperty(card, "animate", {
    configurable: true,
    value: () => ({ finished: Promise.resolve(), cancel: () => {} }),
  });
  dragDouble.scope.current = card;
  adapter.submitAction.mockRejectedValueOnce(new AdapterError(AdapterErrorCode.ACTION_REJECTED, "Action rejected", true));
  try {
    drive(card, { x: 0, y: -120 });
    await waitFor(() => expect(dragDouble.animate).toHaveBeenCalledOnce());
    expect(adapter.submitAction).toHaveBeenCalledOnce();
    // The rose is painted on the card itself while it glides, not on a sibling.
    const rose = card.querySelector<HTMLElement>(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`);
    expect(rose).toBeInTheDocument();
    expect(rose?.style.boxShadow).toContain("0 0 14px 3px");
  } finally {
    endGlide();
    await settle();
  }
  // Back in the hand: no rose edge remains on the returned card, its fan neighbours or the fan.
  expect(document.body.querySelectorAll(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`)).toHaveLength(0);
  expect(document.body.querySelectorAll('[style*="232, 160, 168"]')).toHaveLength(0);
}

function seed(overrides: {
  state?: GameState;
  legalActions?: GameAction[];
  legalActionsByObject?: Record<string, GameAction[]>;
} = {}): void {
  const gameState = overrides.state ?? gameStateFactory.build();
  adapter = buildEngineAdapterMock(gameState);
  // The submitted action must be the one the surface chose: no payment-mode
  // rewrite in the assertion path.
  usePreferencesStore.setState({ spellPaymentMode: "auto", handSort: "none", confirmActivations: false });
  useGameStore.setState({
    gameMode: "local",
    adapter,
    gameState,
    waitingFor: gameState.waiting_for,
    legalActions: overrides.legalActions ?? [],
    legalActionsByObject: overrides.legalActionsByObject ?? {},
    gameSessionGeneration: nextGameSessionGeneration(),
    pendingUndoId: null,
    lastCommittedSeq: 0,
    aiSeatIds: [],
    manaPaymentPreviewSourceIds: [],
    spellCosts: {},
    stateHistory: [],
    eventHistory: [],
    logHistory: [],
    nextLogSeq: 0,
  });
  useUiStore.setState({
    inspectedObjectId: null,
    boardChoiceLayerActive: false,
    mobileHandOpen: false,
    pendingAbilityChoice: null,
    debugInteractionMode: false,
    manualManaOverride: false,
    handFilter: "none",
  });
}

beforeEach(() => {
  abandonPendingDispatches();
  useAnimationStore.getState().clearQueue();
  dragDouble.handlers.clear();
  dragDouble.animate.mockClear();
  dragDouble.scope.current = null;
  dragDouble.mobile = false;
  dragDouble.reducedMotion = false;
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  useUiStore.setState({
    isDragging: false,
    mobileHandGesture: null,
    cardGestureHoldOwners: new Set(),
    draggingGestureOwners: new Set(),
    cardCarrySettleOwners: new Set(),
    cardReturnPreviewOwners: new Set(),
  });
});

afterEach(() => {
  MotionGlobalConfig.skipAnimations = false;
  cleanup();
  dragDouble.handlers.clear();
  dragDouble.motionProps.clear();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  vi.useRealTimers();
});

describe("hand card surface", () => {
  const forest = gameObjectFactory.land().withId(HAND_CARD).inHand().named("Forest").build();

  function setup({
    disabled = false,
    offered = true,
    card = gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Shock").build(),
    action = castSpell(HAND_CARD),
    phase = "PreCombatMain",
    battlefield = [],
    besideHand,
  }: {
    disabled?: boolean;
    offered?: boolean;
    card?: GameObject;
    action?: GameAction;
    phase?: GameState["phase"];
    battlefield?: GameObject[];
    besideHand?: ReactNode;
  } = {}): Element {
    const state = gameStateFactory
      .withPlayers({ id: 0, hand: [HAND_CARD], graveyard: [] }, 1)
      .withObjects(card, ...battlefield)
      .inPhase(phase)
      .build();
    seed({
      state,
      legalActions: offered ? [action] : [],
      legalActionsByObject: offered ? { [String(HAND_CARD)]: [action] } : {},
    });
    const { container } = render(<><PlayerHand interactionDisabled={disabled} />{besideHand}</>);
    return container.querySelector(`[data-hand-card][data-object-id="${HAND_CARD}"]`)!;
  }

  it("gives the compact hand organizer and both selects 44px targets on coarse pointers", () => {
    setup({ card: forest, offered: false });
    const trigger = screen.queryByRole("button", { name: "Organize hand" });
    for (const name of ["h-6", "w-6", "pointer-coarse:before:-inset-y-[10px]", "pointer-coarse:before:-left-5"]) {
      expect(trigger?.classList.contains(name)).toBe(true);
    }
    expect(trigger?.className).not.toContain("touch-tablet:");
    fireEvent.click(trigger!);
    const selects = screen.queryAllByRole("combobox");
    expect(selects).toHaveLength(2);
    for (const select of selects) {
      for (const name of ["pointer-coarse:[&_select]:min-h-11", "pointer-coarse:[&_select]:min-w-11"]) {
        expect(select.parentElement?.parentElement?.classList.contains(name)).toBe(true);
      }
    }
  });

  function setupFan() {
    const cards = [HAND_CARD, 303, 304];
    const state = gameStateFactory.withPlayers({ id: 0, hand: cards }, 1)
      .withObjects(...cards.map((id) => gameObjectFactory.withId(id).inHand().build()))
      .build();
    seed({ state });
    const { container } = render(<PlayerHand />);
    const hand = container.querySelector<HTMLElement>("[data-player-hand]")!;
    const elements = [...hand.querySelectorAll<HTMLElement>("[data-hand-card]")];
    hand.getBoundingClientRect = () => new DOMRect(0, 0, 600, 600);
    elements.forEach((element, index) => {
      element.getBoundingClientRect = () => new DOMRect(80 + 100 * index, 450, 80, 100);
    });
    return { hand, card: elements[0], state, cards };
  }

  it.each(["zero speed", "reduced motion"])("snaps the hand fan and keeps drag scale neutral at %s", (mode) => {
    dragDouble.reducedMotion = mode === "reduced motion";
    if (mode === "zero speed") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const card = setup();
    expect(dragDouble.motionProps.get(card)).toMatchObject({
      layout: false,
      transition: { duration: 0 },
      whileDrag: { scale: 1 },
    });
  });

  it("scales the hand fan's movement and stagger by the animation speed", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    const { hand } = setupFan();
    const third = hand.querySelectorAll("[data-hand-card]")[2];
    expect(dragDouble.motionProps.get(third)).toMatchObject({
      transition: { delay: 2 * 0.06, duration: 2 * CARD_CARRY_REFAN_DURATION_S, layout: { duration: 2 * 0.15 } },
    });
  });

  it("reorders from the release point even with no final drag sample", async () => {
    const { card, cards } = setupFan();
    const handlers = handlersFor(card);
    const sample = pan({ x: -370, y: 0 }); // x=130, still before both neighbours.
    act(() => handlers.onDragStart(pointer("pointerdown"), sample));
    act(() => handlers.onDrag(pointer("pointermove"), sample));
    act(() => handlers.onDragEnd(
      new PointerEvent("pointerup", { pointerId: 1, clientX: 390, clientY: 500 }),
      sample,
    ));
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith(
      { type: "ReorderHand", data: { order: [cards[1], cards[2], cards[0]] } }, 0,
    ));
  });

  it("does not reorder while another seat's cast leaves a card out of the fan", async () => {
    dragDouble.reducedMotion = true;
    const { hand, cards } = setupFan();
    const waiting = {
      type: "TargetSelection", data: { player: 1, pending_cast: { object_id: cards[2] } },
    } as never;
    act(() => useGameStore.setState((s) => ({ waitingFor: waiting, gameState: { ...s.gameState!, waiting_for: waiting } })));
    const card = hand.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${cards[0]}"]`)!;
    await waitFor(() => expect(hand.querySelector(`[data-hand-card][data-object-id="${cards[2]}"]`)).toBeNull());
    const sample = pan({ x: -370, y: 0 });
    const handlers = handlersFor(card);
    act(() => handlers.onDragStart(pointer("pointerdown"), sample));
    act(() => handlers.onDrag(pointer("pointermove"), sample));
    act(() => handlers.onDragEnd(new PointerEvent("pointerup", { pointerId: 1, clientX: 390, clientY: 500 }), sample));
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("clears the hand's dragging layer if the lifted card leaves the fan", async () => {
    const { hand, card, cards, state } = setupFan();
    act(() => handlersFor(card).onDragStart(pointer("pointerdown"), pan({ x: 0, y: 0 })));
    expect(hand.style.zIndex).toBe("40");
    act(() => useGameStore.setState({
      gameState: {
        ...state,
        players: state.players.map((player) => player.id === 0 ? { ...player, hand: cards.slice(1) } : player),
      },
    }));
    await waitFor(() => expect(hand.style.zIndex).toBe(""));
  });

  it("does not cast on the click sequence belonging to a cancelled press", async () => {
    const card = setup();
    expectCancelledDoubleClickDoesNotCast(card);
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("lets a press that ends Lightning Bolt's cancelled return become a drag-to-cast", async () => {
    const action: GameAction = { type: "CastSpell", data: { object_id: HAND_CARD, card_id: HAND_CARD, targets: [] } };
    const card = setup({
      card: gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Lightning Bolt").build(),
      action,
    });
    let release!: () => void;
    const complete = vi.fn(() => release());
    act(() => { release = holdFlightVeil(HAND_CARD, { kind: "cancelled-cast-return", complete }); });
    try {
      expect(card).toHaveClass("opacity-0!");
      fireEvent.pointerDown(card, contact);
      expect(complete).toHaveBeenCalledOnce();
      expect(card).not.toHaveClass("opacity-0!");

      // Motion's pan callbacks for the same press, not another pointerdown.
      const handlers = handlersFor(card);
      const flick = pan({ x: 0, y: -120 });
      act(() => handlers.onDragStart(pointer("pointerdown"), pan({ x: 0, y: 0 })));
      act(() => handlers.onDrag(pointer("pointermove"), flick));
      fireEvent.pointerUp(card, contact);
      act(() => handlers.onDragEnd(pointer("pointerup"), flick));
      fireEvent.click(card, { detail: 1 });
      await settle();
      expect(adapter.submitAction.mock.calls.map(([submitted]) => submitted)).toEqual([action]);
    } finally {
      act(release);
    }
  });

  it("plays Lightning Bolt once from a click on its cancelled return and ends the flight", async () => {
    const action: GameAction = { type: "CastSpell", data: { object_id: HAND_CARD, card_id: HAND_CARD, targets: [] } };
    const card = setup({
      card: gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Lightning Bolt").build(),
      action,
    });
    let release!: () => void;
    const complete = vi.fn(() => release());
    act(() => { release = holdFlightVeil(HAND_CARD, { kind: "cancelled-cast-return", complete }); });
    try {
      expect(flightVeilCovers(useAnimationStore.getState(), HAND_CARD, "Hand")).toBe(true);
      expect(card).toHaveClass("opacity-0!");
      expect(card).not.toHaveStyle({ visibility: "hidden" });

      // The first press ends the return; the fan's ordinary click gesture then
      // selects the card and plays it on the double-click, dispatching once.
      fireEvent.pointerDown(card, contact);
      expect(complete).toHaveBeenCalledOnce();
      expect(flightVeilCovers(useAnimationStore.getState(), HAND_CARD, "Hand")).toBe(false);
      expect(card).not.toHaveClass("opacity-0!");
      fireEvent.pointerUp(card, contact);
      fireEvent.click(card, { detail: 1 });
      await waitFor(() => expect(useUiStore.getState().inspectedObjectId).toBe(HAND_CARD));
      expect(adapter.submitAction).not.toHaveBeenCalled();
      fireEvent.pointerDown(card, contact);
      fireEvent.pointerUp(card, contact);
      fireEvent.click(card, { detail: 2 });
      fireEvent.doubleClick(card, { detail: 2 });
      await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith(action, 0));
      expect(complete).toHaveBeenCalledOnce();
    } finally {
      act(release);
    }
  });

  it("sends nothing for a short drag", async () => {
    const card = setup();
    drive(card, { x: 0, y: 2 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("sends nothing for a sideways drag", async () => {
    const card = setup();
    drive(card, { x: 120, y: -10 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("never acts on pointercancel", async () => {
    const card = setup();
    drive(card, { x: 0, y: -120 }, "pointercancel");
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("sends nothing while the board choice overlay is up", async () => {
    const card = setup({ disabled: true });
    drive(card, { x: 0, y: -120 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("sends exactly one action on a flick", async () => {
    const card = setup();
    drive(card, { x: 0, y: -120 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledTimes(1));
    expect(adapter.submitAction).toHaveBeenCalledWith(castSpell(HAND_CARD), 0);
  });

  it("opens the chooser rather than activating a lone ninjutsu offer on release", async () => {
    const ninja = gameObjectFactory.creature().withId(HAND_CARD).inHand().named("Ninja of the Deep Hours").build();
    const attacker = gameObjectFactory.creature(1, 1).withId(401).named("Flying Men").build();
    const action: GameAction = {
      type: "ActivateNinjutsu",
      data: { ninjutsu_object_id: ninja.id, creature_to_return: attacker.id },
    };
    const card = setup({ card: ninja, action, phase: "DeclareBlockers", battlefield: [attacker] });
    drive(card, { x: 0, y: -120 });
    await settle();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({ objectId: HAND_CARD, actions: [action] });
    expect(adapter.submitAction.mock.calls).toHaveLength(0);
  });

  it("plays a Forest directly on release", async () => {
    const action: GameAction = { type: "PlayLand", data: { object_id: HAND_CARD, card_id: HAND_CARD } };
    const card = setup({ card: forest, action });
    drive(card, { x: 0, y: -120 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith(action, 0));
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  it("shows a refused play's rose edge while the hand card is still offered", async () => {
    await expectRefusalRose(setup());
  });

  it.each(["speed zero", "reduced motion"])("holds an unoffered flick's static rose edge with %s", async (mode) => {
    vi.useFakeTimers();
    const { animationSpeedMultiplier, cardPreviewHoverDelayMs } = usePreferencesStore.getState();
    usePreferencesStore.setState({
      animationSpeedMultiplier: mode === "speed zero" ? 0 : 1,
      cardPreviewHoverDelayMs: 0,
    });
    dragDouble.reducedMotion = mode === "reduced motion";
    try {
      const counterspell = gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Counterspell").build();
      const card = setup({ offered: false, card: counterspell });
      const shake = vi.fn(() => ({ finished: Promise.resolve(), cancel: vi.fn() }));
      Object.defineProperty(card, "animate", { configurable: true, value: shake });
      dragDouble.scope.current = card;
      const hasRose = () => [...card.querySelectorAll("[class]")].some((node) => node.classList.contains(UNPLAYABLE_ROSE_EDGE));

      drive(card, { x: 0, y: -120 });
      expect(hasRose()).toBe(true);
      // Motion off: the edge is held then cut, as before; nothing fades.
      expect(card.querySelector<HTMLElement>(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`)?.style.boxShadow).toBe("");
      await settle();
      expect(shake).not.toHaveBeenCalled();
      expect(dragDouble.animate).toHaveBeenCalledExactlyOnceWith(
        card, expect.objectContaining({ x: 0 }), expect.objectContaining({ duration: 0 }),
      );
      expect(adapter.submitAction).not.toHaveBeenCalled();

      act(() => vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS - 1));
      expect(hasRose()).toBe(true);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBeNull();

      act(() => vi.advanceTimersByTime(1));
      expect(hasRose()).toBe(false);
      expect(document.body.querySelectorAll(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`)).toHaveLength(0);
      fireEvent.mouseLeave(card);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND_CARD);
    } finally {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier, cardPreviewHoverDelayMs }));
    }
  });

  it("keeps a log card clicked during a refusal when a card hovered meanwhile is left after the return", async () => {
    const { cardPreviewMode, cardPreviewHoverDelayMs, logPanelLastChoice } = usePreferencesStore.getState();
    const { logPanelOpen } = useUiStore.getState();
    usePreferencesStore.setState({ cardPreviewMode: "side", cardPreviewHoverDelayMs: 0, logPanelLastChoice: "open" });
    const permanent = gameObjectFactory.creature().withId(401).named("Flying Men").build();
    const card = setup({
      battlefield: [permanent],
      besideHand: <><GameLogPanel /><PermanentCard objectId={permanent.id} /><GameCardPreview /></>,
    });
    act(() => useGameStore.setState({
      logHistory: [{
        seq: 0, turn: 1, phase: "PreCombatMain", category: "Stack",
        segments: [
          { type: "Text", value: "Cast " },
          { type: "CardName", value: { object_id: 42, name: "Lightning Bolt" } },
        ],
        presentation: { importance: "Essential", tone: "Informational", boundary: "None", visibility: "Public" },
      }],
    }));
    adapter.submitAction.mockRejectedValueOnce(new AdapterError(AdapterErrorCode.ACTION_REJECTED, "Action rejected", true));
    const finishGlide = suspendRefusalGlide(card);
    const battlefieldCard = document.querySelector(`[data-permanent-card="${permanent.id}"]`)!;
    try {
      drive(card, { x: 0, y: -120 });
      await settle();
      fireEvent.click(screen.getByRole("button", { name: "Lightning Bolt" }));
      // The refusal's suppression swallows this hover.
      fireEvent.pointerEnter(battlefieldCard, { pointerType: "mouse" });
      fireEvent.mouseEnter(battlefieldCard);
      finishGlide();
      await settle();
      expect(useUiStore.getState().inspectedObjectId).toBe(42);

      fireEvent.pointerLeave(battlefieldCard, { pointerType: "mouse" });
      fireEvent.mouseLeave(battlefieldCard);
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 80)); });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewSticky: true });

      // A later hover replaces it and its leave clears it as usual.
      fireEvent.pointerEnter(battlefieldCard, { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBe(permanent.id);
      fireEvent.pointerLeave(battlefieldCard, { pointerType: "mouse" });
      fireEvent.mouseLeave(battlefieldCard);
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 80)); });
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    } finally {
      finishGlide();
      await settle();
      act(() => {
        useUiStore.getState().dismissPreview();
        useUiStore.setState({ logPanelOpen });
        usePreferencesStore.setState({ cardPreviewMode, cardPreviewHoverDelayMs, logPanelLastChoice });
      });
    }
  });

  it("opens a hand card's long press that completes during the static refusal once the hold ends", async () => {
    vi.useFakeTimers();
    const { animationSpeedMultiplier, cardPreviewHoverDelayMs, cardPreviewMode } = usePreferencesStore.getState();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0, cardPreviewHoverDelayMs: 0, cardPreviewMode: "side" });
    try {
      const counterspell = gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Counterspell").build();
      const forest = gameObjectFactory.withId(303).inHand().named("Forest").build();
      const state = gameStateFactory.withPlayers({ id: 0, hand: [HAND_CARD, 303] }, 1)
        .withObjects(counterspell, forest).build();
      seed({ state });
      const { container } = render(<><PlayerHand /><GameCardPreview /></>);
      const card = container.querySelector(`[data-hand-card][data-object-id="${HAND_CARD}"]`)!;
      const other = container.querySelector(`[data-hand-card][data-object-id="303"]`)!;
      dragDouble.scope.current = card;

      drive(card, { x: 0, y: -120 });
      await settle();
      fireEvent.pointerDown(other, contact);
      act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
      fireEvent.pointerUp(other, contact);
      expect(document.querySelector("[data-card-preview]")).toBeNull();

      act(() => vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS));
      expect(useUiStore.getState().inspectedObjectId).toBe(303);
      expect(useUiStore.getState().previewSticky).toBe(true);
    } finally {
      act(() => {
        useUiStore.getState().dismissPreview();
        usePreferencesStore.setState({ animationSpeedMultiplier, cardPreviewHoverDelayMs, cardPreviewMode });
      });
    }
  });

  it.each([
    ["touch", "mouse", "touch"],
    ["mouse", "mouse", "other"],
    [undefined, "touch", "touch"],
  ] as const)(
    "keeps the hand preview input for %s down and %s click during a refusal",
    async (pointerType, clickType, recorded) => {
      vi.useFakeTimers();
      const { animationSpeedMultiplier, cardPreviewHoverDelayMs, cardPreviewMode } = usePreferencesStore.getState();
      usePreferencesStore.setState({ animationSpeedMultiplier: 0, cardPreviewHoverDelayMs: 0, cardPreviewMode: "follow" });
      try {
        const counterspell = gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Counterspell").build();
        const delver = gameObjectFactory.creature(1, 1).withId(303).inHand().named("Delver of Secrets").build({
          back_face: gameObjectFactory.creature(3, 2).named("Insectile Aberration").build(),
        });
        const state = gameStateFactory.withPlayers({ id: 0, hand: [HAND_CARD, 303] }, 1)
          .withObjects(counterspell, delver).build();
        seed({ state });
        const { container } = render(<><PlayerHand /><GameCardPreview /></>);
        const card = container.querySelector(`[data-hand-card][data-object-id="${HAND_CARD}"]`)!;
        const other = container.querySelector(`[data-hand-card][data-object-id="303"]`)!;
        dragDouble.scope.current = card;

        drive(card, { x: 0, y: -120 });
        await settle();
        const matches = other.matches.bind(other);
        vi.spyOn(other, "matches").mockImplementation((selector) => selector === ":hover" || matches(selector));
        vi.spyOn(other, "getBoundingClientRect").mockReturnValue(new DOMRect(400, 600, 100, 140));
        if (pointerType) {
          fireEvent.pointerDown(other, { ...contact, pointerType });
          fireEvent.pointerUp(other, { ...contact, pointerType });
        }
        // WebKit can report a finger's compatibility click as a mouse click.
        fireEvent(other, new PointerEvent("click", { bubbles: true, cancelable: true, detail: 1, pointerType: clickType }));
        expect(document.querySelector("[data-card-preview]")).toBeNull();
        expect(useUiStore.getState().cardReturnPreviewOwners.size).toBeGreaterThan(0);

        act(() => vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS));
        expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 303, previewSticky: true, previewInput: recorded });
        expect(document.querySelector("[data-card-preview] img")).toHaveAttribute("alt", "Delver of Secrets");
        const flip = screen.queryByRole("button", { name: /Flip/ });
        if (recorded === "touch") {
          expect(flip).toBeInTheDocument();
          fireEvent.mouseLeave(other, { relatedTarget: flip });
          act(() => vi.advanceTimersByTime(60));
          expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 303, previewInput: "touch" });
          expect(flip).toBeInTheDocument();
        } else {
          expect(flip).not.toBeInTheDocument();
          act(() => useUiStore.getState().dismissPreview());
          fireEvent.mouseEnter(other);
          expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 303, previewSticky: false });
          fireEvent.mouseLeave(other, { relatedTarget: document.body });
          act(() => vi.advanceTimersByTime(60));
          expect(useUiStore.getState().inspectedObjectId).toBeNull();
        }
      } finally {
        act(() => {
          useUiStore.getState().dismissPreview();
          usePreferencesStore.setState({ animationSpeedMultiplier, cardPreviewHoverDelayMs, cardPreviewMode });
        });
      }
    },
  );

  it("returns a sideways drag quietly and leaves hover enabled at motion speed zero", async () => {
    const { animationSpeedMultiplier, cardPreviewHoverDelayMs } = usePreferencesStore.getState();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0, cardPreviewHoverDelayMs: 0 });
    try {
      const card = setup({ offered: false });
      dragDouble.scope.current = card;

      drive(card, { x: 120, y: -10 });
      expect([...card.querySelectorAll("[class]")].some((node) => node.classList.contains(UNPLAYABLE_ROSE_EDGE))).toBe(false);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND_CARD);
      await settle();
      expect(adapter.submitAction).not.toHaveBeenCalled();
    } finally {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier, cardPreviewHoverDelayMs }));
    }
  });

  it("cancels a paused static refusal timer and releases suppression on a new lift or unmount", async () => {
    vi.useFakeTimers();
    const { animationSpeedMultiplier } = usePreferencesStore.getState();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    try {
      const card = setup({ offered: false });
      dragDouble.scope.current = card;
      const flick = { x: 0, y: -120 };
      drive(card, flick);
      await settle();
      const [firstOwner] = useUiStore.getState().cardReturnPreviewOwners;
      expect(firstOwner).toBeDefined();

      fireEvent.pointerDown(card, contact);
      act(() => vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS));
      expect(useUiStore.getState().cardReturnPreviewOwners).toEqual(new Set([firstOwner]));

      const handlers = handlersFor(card);
      act(() => handlers.onDragStart(pointer("pointerdown"), pan({ x: 0, y: 0 })));
      expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
      fireEvent.pointerUp(card, contact);
      act(() => handlers.onDragEnd(pointer("pointerup"), pan(flick)));
      await settle();
      expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(1);

      cleanup();
      expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    } finally {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier }));
    }
  });

  it.each(["speed zero", "reduced motion"])("restarts the static rose hold after a stationary press with %s", async (mode) => {
    vi.useFakeTimers();
    const { animationSpeedMultiplier, cardPreviewHoverDelayMs } = usePreferencesStore.getState();
    usePreferencesStore.setState({
      animationSpeedMultiplier: mode === "speed zero" ? 0 : 1,
      cardPreviewHoverDelayMs: 0,
    });
    dragDouble.reducedMotion = mode === "reduced motion";
    try {
      const counterspell = gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Counterspell").build();
      const card = setup({ offered: false, card: counterspell });
      dragDouble.scope.current = card;
      const hasRose = () => [...card.querySelectorAll("[class]")].some((node) => node.classList.contains(UNPLAYABLE_ROSE_EDGE));

      drive(card, { x: 0, y: -120 });
      await settle();
      act(() => vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS - 1));
      expect(hasRose()).toBe(true);
      dragDouble.animate.mockClear();

      fireEvent.pointerDown(card, contact);
      act(() => vi.advanceTimersByTime(1));
      fireEvent.pointerUp(card, contact);
      await settle();
      expect(dragDouble.animate).toHaveBeenCalledExactlyOnceWith(card, expect.objectContaining({ x: 0 }), { duration: 0 });

      act(() => vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS - 1));
      expect(hasRose()).toBe(true);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBeNull();

      act(() => vi.advanceTimersByTime(1));
      expect(hasRose()).toBe(false);
      expect(document.body.querySelectorAll(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`)).toHaveLength(0);
      fireEvent.mouseLeave(card);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND_CARD);
    } finally {
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier, cardPreviewHoverDelayMs }));
    }
  });

  it("shakes an unoffered card flicked past the line, then glides it home, sending nothing", async () => {
    const card = setup({ offered: false });
    const shake = vi.fn(() => ({ finished: Promise.resolve(), cancel: vi.fn() }));
    Object.defineProperty(card, "animate", { configurable: true, value: shake });
    dragDouble.scope.current = card;
    drive(card, { x: 0, y: -120 });
    await settle();
    expect(shake).toHaveBeenCalledTimes(1);
    expect(dragDouble.animate).toHaveBeenCalledWith(card, expect.objectContaining({ x: 0 }),
      expect.objectContaining({ duration: 0.45 }));
    expect(adapter.submitAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().cardGestureHoldOwners.size).toBe(0);
  });

  it("ignores a fresh hand hover during a refused glide, then shows it after settlement", async () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 0 });
    const card = setup({ offered: false });
    let endGlide!: () => void;
    const glide = new Promise<undefined>((resolve) => { endGlide = () => resolve(undefined); });
    dragDouble.animate.mockReturnValueOnce(glide);
    Object.defineProperty(card, "animate", {
      configurable: true,
      value: () => ({ finished: Promise.resolve(), cancel: () => {} }),
    });
    dragDouble.scope.current = card;
    try {
      drive(card, { x: 0, y: -120 });
      await settle();
      expect(dragDouble.animate).toHaveBeenCalledOnce();
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    } finally {
      endGlide();
      await settle();
    }
    fireEvent.mouseLeave(card);
    fireEvent.mouseEnter(card);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND_CARD);
  });

  it("keeps hover closed when a plain press pauses and resumes a refused glide", async () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 0 });
    const card = setup({ offered: false });
    const finishGlide = suspendRefusalGlide(card);
    drive(card, { x: 0, y: -120 });
    await settle();

    const finishResumedReturn = suspendNextReturn();
    try {
      fireEvent.pointerDown(card, contact);
      await settle();
      expect(dragDouble.animate.mock.calls).toHaveLength(1);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBe(null);

      fireEvent.pointerUp(card, contact);
      await settle();
      expect(dragDouble.animate.mock.calls).toHaveLength(2);
      fireEvent.mouseLeave(card);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBe(null);
    } finally {
      finishGlide();
      finishResumedReturn();
      await settle();
    }

    fireEvent.mouseLeave(card);
    fireEvent.mouseEnter(card);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND_CARD);
  });

  it("opens hover previews again when a resumed refusal return is replaced and never settles", async () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 0 });
    vi.useFakeTimers();
    try {
      const card = setup({ offered: false });
      const finishGlide = suspendRefusalGlide(card);
      drive(card, { x: 0, y: -120 });
      await settle();

      // A click that selects the card replaces the resumed return on the same
      // value; Motion never settles the replaced animation.
      dragDouble.animate.mockReturnValueOnce(Object.assign(new Promise<undefined>(() => {}), { stop: () => {} }));
      fireEvent.pointerDown(card, contact);
      fireEvent.pointerUp(card, contact);
      await settle();
      finishGlide();
      await settle();
      fireEvent.mouseLeave(card);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBe(null);

      await act(async () => { await vi.advanceTimersByTimeAsync(3_000); });
      fireEvent.mouseLeave(card);
      fireEvent.mouseEnter(card);
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND_CARD);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a clicked log card after a refused glide without replaying a hover", async () => {
    const { cardPreviewMode, cardPreviewHoverDelayMs, logPanelLastChoice } = usePreferencesStore.getState();
    const { logPanelOpen } = useUiStore.getState();
    usePreferencesStore.setState({ cardPreviewMode: "side", cardPreviewHoverDelayMs: 0, logPanelLastChoice: "open" });
    restCarryAtOnce();
    const card = setup({ offered: false, besideHand: <><GameLogPanel /><GameCardPreview /></> });
    act(() => useGameStore.setState({
      logHistory: [{
        seq: 0, turn: 1, phase: "PreCombatMain", category: "Stack",
        segments: [
          { type: "Text", value: "Cast " },
          { type: "CardName", value: { object_id: 42, name: "Lightning Bolt" } },
        ],
        presentation: { importance: "Essential", tone: "Informational", boundary: "None", visibility: "Public" },
      }],
    }));
    const finishGlide = suspendRefusalGlide(card);
    try {
      drive(card, { x: 0, y: -120 });
      expectCarryHeld();
      await settle();

      fireEvent.click(screen.getByRole("button", { name: "Lightning Bolt" }));
      fireEvent.mouseEnter(card);
      expect(document.querySelector("[data-card-preview]")).toBe(null);

      finishGlide();
      await settle();
      await carryAtRest();
      expect(screen.queryByRole("img", { name: "Lightning Bolt" })?.closest("[data-card-preview]") != null).toBe(true);
    } finally {
      finishGlide();
      await settle();
      act(() => {
        useUiStore.getState().dismissPreview();
        useUiStore.setState({ logPanelOpen });
        usePreferencesStore.setState({ cardPreviewMode, cardPreviewHoverDelayMs, logPanelLastChoice });
      });
    }
  });

  it("keeps a log card clicked while a refused cast is pending, and shows it after the return", async () => {
    const { cardPreviewMode, cardPreviewHoverDelayMs, logPanelLastChoice } = usePreferencesStore.getState();
    const { logPanelOpen } = useUiStore.getState();
    usePreferencesStore.setState({ cardPreviewMode: "side", cardPreviewHoverDelayMs: 0, logPanelLastChoice: "open" });
    restCarryAtOnce();
    const card = setup({ besideHand: <><GameLogPanel /><GameCardPreview /></> });
    act(() => useGameStore.setState({
      logHistory: [{
        seq: 0, turn: 1, phase: "PreCombatMain", category: "Stack",
        segments: [
          { type: "Text", value: "Cast " },
          { type: "CardName", value: { object_id: 42, name: "Lightning Bolt" } },
        ],
        presentation: { importance: "Essential", tone: "Informational", boundary: "None", visibility: "Public" },
      }],
    }));
    let reject!: (error: unknown) => void;
    adapter.submitAction.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
    const finishGlide = suspendRefusalGlide(card);
    try {
      drive(card, { x: 0, y: -120 });
      expectCarryHeld();
      await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledOnce());

      fireEvent.click(screen.getByRole("button", { name: "Lightning Bolt" }));
      await act(async () => {
        reject(new AdapterError(AdapterErrorCode.ACTION_REJECTED, "Action rejected", true));
        await Promise.resolve();
      });
      await settle();
      expect(document.querySelector("[data-card-preview]")).toBe(null);

      finishGlide();
      await settle();
      await carryAtRest();
      expect(screen.queryByRole("img", { name: "Lightning Bolt" })?.closest("[data-card-preview]") != null).toBe(true);
    } finally {
      finishGlide();
      await settle();
      act(() => {
        useUiStore.getState().dismissPreview();
        useUiStore.setState({ logPanelOpen });
        usePreferencesStore.setState({ cardPreviewMode, cardPreviewHoverDelayMs, logPanelLastChoice });
      });
    }
  });

  it("keeps a log card clicked while a cast is pending when a hover over another card follows", async () => {
    const { cardPreviewMode, cardPreviewHoverDelayMs, logPanelLastChoice } = usePreferencesStore.getState();
    const { logPanelOpen } = useUiStore.getState();
    usePreferencesStore.setState({ cardPreviewMode: "side", cardPreviewHoverDelayMs: 0, logPanelLastChoice: "open" });
    const permanent = gameObjectFactory.creature().withId(401).named("Flying Men").build();
    restCarryAtOnce();
    const card = setup({
      battlefield: [permanent],
      besideHand: <><GameLogPanel /><PermanentCard objectId={permanent.id} /><GameCardPreview /></>,
    });
    act(() => useGameStore.setState({
      logHistory: [{
        seq: 0, turn: 1, phase: "PreCombatMain", category: "Stack",
        segments: [
          { type: "Text", value: "Cast " },
          { type: "CardName", value: { object_id: 42, name: "Lightning Bolt" } },
        ],
        presentation: { importance: "Essential", tone: "Informational", boundary: "None", visibility: "Public" },
      }],
    }));
    let reject!: (error: unknown) => void;
    adapter.submitAction.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
    const finishGlide = suspendRefusalGlide(card);
    try {
      drive(card, { x: 0, y: -120 });
      expectCarryHeld();
      await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledOnce());

      fireEvent.click(screen.getByRole("button", { name: "Lightning Bolt" }));
      fireEvent.pointerEnter(document.querySelector(`[data-permanent-card="${permanent.id}"]`)!, { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBe(permanent.id);
      await act(async () => {
        reject(new AdapterError(AdapterErrorCode.ACTION_REJECTED, "Action rejected", true));
        await Promise.resolve();
      });
      await settle();
      expect(document.querySelector("[data-card-preview]")).toBe(null);

      finishGlide();
      await settle();
      await carryAtRest();
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
      expect(screen.queryAllByRole("img", { name: "Flying Men" }).some((image) =>
        image.closest("[data-card-preview]") !== null,
      )).toBe(false);
      expect(screen.queryByRole("img", { name: "Lightning Bolt" })?.closest("[data-card-preview]") != null).toBe(true);
    } finally {
      finishGlide();
      await settle();
      act(() => {
        useUiStore.getState().dismissPreview();
        useUiStore.setState({ logPanelOpen });
        usePreferencesStore.setState({ cardPreviewMode, cardPreviewHoverDelayMs, logPanelLastChoice });
      });
    }
  });

  it.each([
    ["long press", "press"],
    ["tap", "tap"],
  ])("shows a battlefield %s after a refused glide without a second %s", async (gesture) => {
    const isTap = gesture === "tap";
    dragDouble.mobile = isTap;
    vi.useFakeTimers();
    const { cardPreviewMode, cardPreviewHoverDelayMs } = usePreferencesStore.getState();
    usePreferencesStore.setState({ cardPreviewMode: "side", cardPreviewHoverDelayMs: 0 });
    const permanent = gameObjectFactory.creature().withId(401).named("Flying Men").build();
    // Only the press case flicks a card, so only it has a carry to rest.
    if (!isTap) restCarryAtOnce();
    const card = setup({
      offered: false,
      battlefield: [permanent],
      besideHand: <><PermanentCard objectId={permanent.id} /><GameCardPreview /></>,
    });
    const battlefieldCard = document.querySelector(`[data-permanent-card="${permanent.id}"]`)!;
    // On a mobile layout the hand cards take no flick (the scrub hook owns the hand and
    // its glide), so the tap case holds the glide's own suppression owner directly.
    const finishGlide = isTap
      ? () => act(() => useUiStore.getState().releaseCardReturnPreview("mobile-glide"))
      : suspendRefusalGlide(card);
    try {
      if (isTap) {
        act(() => useUiStore.getState().suppressCardReturnPreview("mobile-glide"));
      } else {
        drive(card, { x: 0, y: -120 });
        expectCarryHeld();
        await settle();
      }
      if (!isTap) {
        fireEvent.pointerEnter(battlefieldCard, { pointerType: "mouse" });
        expect(useUiStore.getState().inspectedObjectId).toBeNull();
      }

      const touch = { ...contact, pointerType: "touch", clientX: 10, clientY: 10 };
      fireEvent.pointerDown(battlefieldCard, touch);
      if (!isTap) act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
      fireEvent.pointerUp(battlefieldCard, touch);
      fireEvent.click(battlefieldCard, { detail: 1 });
      expect(document.querySelector("[data-card-preview]")).toBeNull();

      finishGlide();
      await settle();
      if (!isTap) await carryAtRest();
      expect(screen.queryAllByRole("img", { name: "Flying Men" }).some((image) =>
        image.closest("[data-card-preview]") !== null,
      )).toBe(true);
      // The press's own preview, not a hover replayed on release.
      if (!isTap) expect(useUiStore.getState().previewInput).toBe("touch");
    } finally {
      finishGlide();
      await settle();
      act(() => {
        useUiStore.getState().dismissPreview();
        usePreferencesStore.setState({ cardPreviewMode, cardPreviewHoverDelayMs });
      });
    }
  });

  it("keeps an unoffered card's sideways drag a plain reorder, with no shake", async () => {
    const card = setup({ offered: false });
    const shake = vi.fn();
    Object.defineProperty(card, "animate", { configurable: true, value: shake });
    drive(card, { x: 120, y: -10 });
    await settle();
    expect(shake).not.toHaveBeenCalled();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("swallows the click after a drag but keeps a plain click", async () => {
    const card = setup();
    drive(card, { x: 80, y: -5 });
    await settle();
    fireEvent.click(card, { detail: 1 });
    await settle();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    // A fresh render without a gesture: the ordinary click still inspects.
    cleanup();
    const plain = setup();
    fireEvent.click(plain);
    await settle();
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND_CARD);
  });
});

describe("wing card surface", () => {
  it("scales its movement by the animation speed", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    expect(dragDouble.motionProps.get(setup())).toMatchObject({
      transition: { duration: 2 * 0.25, layout: { duration: 2 * 0.15 } },
    });
  });

  function setup({
    disabled = false,
    wing = gameObjectFactory.instant().withId(WING_CARD).inGraveyard().named("Think Twice").build(),
    action = castSpell(WING_CARD),
  } = {}): Element {
    const handCard = gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Shock").build();
    const state = gameStateFactory
      .withPlayers({ id: 0, hand: [HAND_CARD], graveyard: [WING_CARD] }, 1)
      .withObjects(wing, handCard)
      .build();
    seed({
      state,
      legalActions: [action],
      legalActionsByObject: { [String(WING_CARD)]: [action] },
    });
    const { container } = render(<PlayerHand interactionDisabled={disabled} />);
    return container.querySelector(`[data-zone-fan-card][data-object-id="${WING_CARD}"]`)!;
  }

  // A held wing closes on lift; a tap during a refused return opens the preview that stays.
  it("keeps a zone fan touch preview when the mouse leaves into its overlay", async () => {
    vi.useFakeTimers();
    const { animationSpeedMultiplier } = usePreferencesStore.getState();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    try {
      const wing = setup();
      const card = document.querySelector(`[data-hand-card][data-object-id="${HAND_CARD}"]`)!;
      dragDouble.scope.current = card;
      drive(card, { x: 0, y: -120 });
      await settle();
      const touch = { ...contact, pointerType: "touch" };
      fireEvent.pointerDown(wing, touch);
      fireEvent.pointerUp(wing, touch);
      fireEvent(wing, new PointerEvent("click", { bubbles: true, cancelable: true, detail: 1, pointerType: "touch" }));
      act(() => vi.advanceTimersByTime(UNPLAYABLE_ROSE_MS));
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: WING_CARD, previewInput: "touch" });
      const overlay = render(<div data-card-preview data-testid="overlay" />).getByTestId("overlay");
      fireEvent.mouseLeave(wing, { relatedTarget: overlay });
      act(() => vi.advanceTimersByTime(60));
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: WING_CARD, previewInput: "touch" });
    } finally {
      act(() => {
        useUiStore.getState().dismissPreview();
        usePreferencesStore.setState({ animationSpeedMultiplier });
      });
    }
  });

  it("does not cast on the click sequence belonging to a cancelled press", async () => {
    const wing = setup();
    expectCancelledDoubleClickDoesNotCast(wing);
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("sends nothing for a short or sideways drag", async () => {
    const wing = setup();
    drive(wing, { x: 0, y: -5 });
    await settle();
    drive(wing, { x: 120, y: -10 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("never acts on pointercancel", async () => {
    const wing = setup();
    drive(wing, { x: 0, y: -120 }, "pointercancel");
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("sends exactly one action on a flick", async () => {
    const wing = setup();
    drive(wing, { x: 0, y: -80 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledTimes(1));
    expect(adapter.submitAction).toHaveBeenCalledWith(castSpell(WING_CARD), 0);
  });

  it("submits a lone Unearth offer on a flick with activation confirmation off", async () => {
    const zombie = gameObjectFactory.creature(2, 1).withId(WING_CARD).inGraveyard().named("Dregscape Zombie")
      .withCost(["B"], 1).build({
        abilities: [{ effect: { type: "ChangeZone" }, consumes_source: false, description: "Unearth {B}" }],
      });
    const action: GameAction = { type: "ActivateAbility", data: { source_id: WING_CARD, ability_index: 0 } };
    const wing = setup({ wing: zombie, action });
    drive(wing, { x: 0, y: -80 });
    await settle();
    expect(useUiStore.getState().pendingAbilityChoice).toBe(null);
    expect(adapter.submitAction.mock.calls).toEqual([[action, 0]]);
  });

  it("shows a refused play's rose edge while the wing card is still offered", async () => {
    await expectRefusalRose(setup());
  });

  it("sends nothing while the board choice overlay is up", async () => {
    const wing = setup({ disabled: true });
    drive(wing, { x: 0, y: -80 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("swallows the click after a drag", async () => {
    const wing = setup();
    drive(wing, { x: 90, y: -5 });
    await settle();
    fireEvent.click(wing, { detail: 1 });
    await settle();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });
});

describe("companion surface", () => {
  const companion: CompanionInfo = {
    card: { card: { name: "Lurrus of the Dream-Den" }, count: 1 },
    used: false,
  };

  function setup({ canActivate = true, overlay = false, slimBar = false, zIndex = 1 } = {}): Element {
    seed();
    useGameStore.setState({ legalActions: [{ type: "CompanionToHand" }] });
    if (overlay) useUiStore.setState({ boardChoiceLayerActive: true });
    const { container } = render(
      <CompanionFanCard
        companion={companion}
        canActivate={canActivate}
        theme={ZONE_THEME.companion}
        rotation={0}
        arcOffset={0}
        restingY={0}
        hoverY={0}
        marginLeft={0}
        zIndex={zIndex}
        slimBar={slimBar}
        expanded={false}
      />,
    );
    return container.querySelector<HTMLElement>("[data-companion-fan-card]")!;
  }

  // The slim bar stacks the card on its wrapper layer; elsewhere the card carries it.
  const stacked = (card: HTMLElement) => card.parentElement!.style.zIndex || card.style.zIndex;

  it("keeps the trailing companion under the slim bar at rest and on refusal, but above it while held", () => {
    vi.useFakeTimers();
    const card = setup({ slimBar: true, zIndex: 40, canActivate: false }) as HTMLElement;
    const rest = Number(stacked(card));
    expect(rest).toBeLessThan(GAME_Z.slimBar);

    const handlers = handlersFor(card);
    const offset = pan({ x: 0, y: -120 });
    act(() => handlers.onDragStart(pointer("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => handlers.onDrag(pointer("pointermove"), offset));
    expect(Number(stacked(card))).toBeGreaterThan(GAME_Z.slimBar);
    act(() => handlers.onDragEnd(pointer("pointerup"), offset));
    expect(card.querySelector(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`)).not.toBeNull();
    expect(Number(stacked(card))).toBeGreaterThan(rest);
    expect(Number(stacked(card))).toBeLessThan(GAME_Z.slimBar);
  });

  it("forgets a hover that ends while the slim bar holds the companion down", () => {
    const view = (slimBar: boolean) => (
      <CompanionFanCard
        companion={companion}
        canActivate
        theme={ZONE_THEME.companion}
        rotation={0}
        arcOffset={0}
        restingY={0}
        hoverY={0}
        marginLeft={0}
        zIndex={1}
        slimBar={slimBar}
        expanded={false}
      />
    );
    seed();
    const { container, rerender } = render(view(false));
    const card = container.querySelector<HTMLElement>("[data-companion-fan-card]")!;
    const hover = (name: "onHoverStart" | "onHoverEnd") => act(() => {
      dragDouble.motionProps.get(card)?.[name]?.();
    });
    const rest = stacked(card);

    hover("onHoverStart");
    expect(Number(stacked(card))).toBe(GAME_Z.handActive);
    rerender(view(true));
    expect(stacked(card)).toBe(rest);
    hover("onHoverEnd");
    rerender(view(false));
    expect(stacked(card)).toBe(rest);
  });

  it("scales the companion fan's movement by the animation speed", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    expect(dragDouble.motionProps.get(setup())).toMatchObject({
      transition: { duration: 2 * 0.25, layout: { duration: 2 * 0.15 } },
    });
  });

  it.each(["zero speed", "reduced motion"])("snaps the companion fan and keeps drag scale neutral at %s", (mode) => {
    dragDouble.reducedMotion = mode === "reduced motion";
    if (mode === "zero speed") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const card = setup();
    expect(dragDouble.motionProps.get(card)).toMatchObject({
      layout: false,
      transition: { duration: 0 },
      whileDrag: { scale: 1 },
    });
  });

  it("keeps the companion unused after a cancelled touch and an unrelated mouse release", async () => {
    const card = setup({ slimBar: true });
    const finger = { ...contact, pointerType: "touch", pointerId: 7 };
    fireEvent.pointerDown(card, finger);
    fireEvent.pointerDown(document.body, contact);
    fireEvent.pointerUp(card, finger);
    fireEvent.pointerUp(document.body, contact);
    fireEvent.click(card, { detail: 1 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();

    fireEvent.pointerDown(card, contact);
    fireEvent.pointerUp(card, contact);
    fireEvent.click(card, { detail: 1 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith({ type: "CompanionToHand" }, 0));
  });

  it("does not activate on the cancelled click, but does on a fresh tap", async () => {
    const card = setup();
    cancelPress(card);
    fireEvent.click(card, { detail: 1 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
    fireEvent.pointerDown(card, contact);
    fireEvent.pointerUp(card, contact);
    fireEvent.click(card, { detail: 1 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith({ type: "CompanionToHand" }, 0));
  });

  it("lets the companion activate on touch without letting the mobile hand capture it", async () => {
    dragDouble.mobile = true;
    const state = gameStateFactory.withPlayers({ id: 0, companion }, 1).build();
    seed({ state, legalActions: [{ type: "CompanionToHand" }] });
    const { container } = render(<PlayerHand />);
    const card = container.querySelector('img[alt="Lurrus of the Dream-Den"]')!;
    const hand = container.querySelector("[data-player-hand]")!;
    let target: Element = card;
    Object.defineProperty(hand, "setPointerCapture", { value: () => { target = hand; } });
    const touch = { ...contact, pointerType: "touch" };
    fireEvent.pointerDown(card, touch);
    fireEvent.pointerUp(target, touch);
    fireEvent.click(target, { detail: 1 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith({ type: "CompanionToHand" }, 0));
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
  });

  it("sends nothing for a short or sideways drag", async () => {
    const card = setup();
    drive(card, { x: 0, y: -5 });
    await settle();
    drive(card, { x: 90, y: -5 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("never acts on pointercancel", async () => {
    const card = setup();
    drive(card, { x: 0, y: -120 }, "pointercancel");
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("sends exactly one activation on a flick", async () => {
    const card = setup();
    drive(card, { x: 0, y: -80 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledTimes(1));
    expect(adapter.submitAction).toHaveBeenCalledWith({ type: "CompanionToHand" }, 0);
  });

  it("shows the rose edge when the offered companion action is refused", async () => {
    await expectRefusalRose(setup());
  });

  it("does not activate twice when the synthetic click follows the flick", async () => {
    const card = setup();
    drive(card, { x: 0, y: -80 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledTimes(1));
    fireEvent.click(card, { detail: 1 });
    await settle();
    expect(adapter.submitAction).toHaveBeenCalledTimes(1);
  });

  it("keeps a plain click activation", async () => {
    const card = setup();
    fireEvent.click(card);
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledTimes(1));
  });

  it("sends nothing while the board choice overlay is up", async () => {
    const card = setup({ overlay: true });
    drive(card, { x: 0, y: -80 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });
});

describe("commander surface", () => {
  function setup({ overlay = false, burstLayer = false } = {}): Element {
    const commander = buildCommanderGameObject({
      id: COMMANDER_ID,
      owner: 0,
      controller: 0,
      name: "Jenara, Asura of War",
    });
    const state = gameStateFactory
      .withPlayers(0, 1)
      .withObjects(commander)
      .build();
    state.command_zone = [COMMANDER_ID];
    state.battlefield = [];
    seed({
      state,
      legalActions: [castSpell(COMMANDER_ID)],
      legalActionsByObject: { [String(COMMANDER_ID)]: [castSpell(COMMANDER_ID)] },
    });
    if (overlay) useUiStore.setState({ boardChoiceLayerActive: true });
    const { container } = render(
      <>
        <CommanderCardZone playerId={0} />
        {burstLayer && <CommanderCastBurstLayer />}
      </>,
    );
    return container.querySelector(`[data-object-id="${COMMANDER_ID}"]`)!;
  }

  function positionCarriedFace(card: Element) {
    const carried = card.querySelector("[data-card-carry]")!;
    vi.spyOn(carried, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 100, 120, 168));
  }

  it.each(["zero speed", "reduced motion"])("keeps commander drag scale neutral at %s", (mode) => {
    dragDouble.reducedMotion = mode === "reduced motion";
    if (mode === "zero speed") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const card = setup();
    const whileDrag = dragDouble.motionProps.get(card)?.whileDrag;
    expect(whileDrag).toMatchObject({ cursor: "grabbing" });
    expect(whileDrag).not.toHaveProperty("scale");
  });

  it("does not cast on the click sequence belonging to a cancelled press", async () => {
    const card = setup();
    expectCancelledDoubleClickDoesNotCast(card);
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("ignores an outstanding mana preview when the lifted commander unmounts", async () => {
    const card = setup();
    let complete!: (sources: number[]) => void;
    const preview = new Promise<number[]>((resolve) => { complete = resolve; });
    adapter.previewManaPayment = vi.fn(() => preview);
    act(() => handlersFor(card).onDragStart(pointer("pointerdown"), pan({ x: 0, y: 0 })));
    expect(adapter.previewManaPayment).toHaveBeenCalledOnce();
    cleanup();
    complete([77]);
    await settle();
    expect(useGameStore.getState().manaPaymentPreviewSourceIds).toEqual([]);
  });

  it("does not cast at 79 px up, sideways, or on pointercancel", async () => {
    const card = setup();
    drive(card, { x: 0, y: -79 });
    await settle();
    drive(card, { x: 100, y: -60 });
    await settle();
    drive(card, { x: 0, y: -200 }, "pointercancel");
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("casts exactly once at 80 px upward", async () => {
    const card = setup();
    drive(card, { x: 0, y: -80 });
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledTimes(1));
    expect(adapter.submitAction).toHaveBeenCalledWith(castSpell(COMMANDER_ID), 0);
  });

  it("keeps the acknowledged cast burst after the commander leaves its zone", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const card = setup({ burstLayer: true });
    positionCarriedFace(card);
    drive(card, { x: 0, y: -80 });
    const burst = await screen.findByTestId("commander-cast-burst");
    const state = useGameStore.getState().gameState!;
    act(() => useGameStore.setState({ gameState: { ...state, command_zone: [] } }));
    expect(card).not.toBeInTheDocument();
    expect(burst).toBeInTheDocument();
  });

  it("shows the reference acknowledgement spark when payment is still open", async () => {
    const card = setup({ burstLayer: true });
    positionCarriedFace(card);
    const before = useGameStore.getState().gameState!;
    const waiting_for = gameStateFactory.payCost().build().waiting_for;
    adapter.getState.mockResolvedValue({ ...before, waiting_for });
    // The announcement applies but does not produce a SpellCast event.
    drive(card, { x: 0, y: -80 });
    expect(await screen.findByTestId("commander-cast-burst")).toBeInTheDocument();
    expect(useGameStore.getState().waitingFor?.type).toBe("PayCost");
  });

  it("clears a visible spark when a takeback is approved", async () => {
    const card = setup({ burstLayer: true });
    positionCarriedFace(card);
    drive(card, { x: 0, y: -80 });
    const burst = await screen.findByTestId("commander-cast-burst");
    act(() => useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 })));
    expect(burst).not.toBeInTheDocument();
  });

  it("does not flash an accepted spark whose outcome arrives after a takeback", async () => {
    const card = setup({ burstLayer: true });
    positionCarriedFace(card);
    const rewindBefore = useGameStore.getState().rewindCount;
    // Dispatch decides 'applied' at the snapshot commit; the store notifies
    // subscribers before the gesture's awaited continuation resumes.
    const unsubscribe = useGameStore.subscribe((next, previous) => {
      if (next.lastCommittedSeq === previous.lastCommittedSeq) return;
      useGameStore.setState({ rewindCount: rewindBefore + 1 });
    });
    try {
      drive(card, { x: 0, y: -80 });
      await waitFor(() => expect(useGameStore.getState().rewindCount).toBe(rewindBefore + 1));
      await settle();
      expect(screen.queryByTestId("commander-cast-burst")).not.toBeInTheDocument();
    } finally {
      unsubscribe();
    }
  });

  it("shows a refused play's rose edge while the commander is still offered", async () => {
    await expectRefusalRose(setup());
  });

  it("sends nothing while the board choice overlay is up", async () => {
    const card = setup({ overlay: true });
    drive(card, { x: 0, y: -120 });
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("re-reads the arm band at release", async () => {
    const card = setup();
    const handlers = handlersFor(card);
    act(() => handlers.onDragStart(pointer("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => handlers.onDrag(pointer("pointermove"), pan({ x: 0, y: -120 })));
    const frame = card.closest("[data-commander-cast-frame]");
    expect(frame?.querySelector("[data-commander-cast-affordance]")).toHaveAttribute("data-armed", "true");
    // The pointer returns below the band before release: armed toggles back.
    act(() => handlers.onDrag(pointer("pointermove"), pan({ x: 0, y: -20 })));
    expect(frame?.querySelector("[data-commander-cast-affordance]")).not.toHaveAttribute("data-armed");
    act(() => handlers.onDragEnd(pointer("pointerup"), pan({ x: 0, y: -20 })));
    await settle();
    expect(adapter.submitAction).not.toHaveBeenCalled();
  });

  it("swallows the click after a drag but keeps a plain click", async () => {
    const card = setup();
    drive(card, { x: 60, y: -30 });
    await settle();
    fireEvent.click(card, { detail: 1 });
    await settle();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    cleanup();
    const plain = setup();
    fireEvent.click(plain);
    await settle();
    expect(useUiStore.getState().inspectedObjectId).toBe(COMMANDER_ID);
  });
});
