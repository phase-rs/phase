/**
 * F4: the press that ends a cancelled cast's return is the same press the fan
 * gesture handles, so a drag-to-play from it still reaches the drag handlers.
 * Framer's pointer pipeline cannot be driven in happy-dom, so `motion.*` is
 * doubled by a plain element that captures the REAL drag handlers the component
 * passed down; the gesture hook, release decision and dispatch run for real.
 */
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import type { PanInfo } from "framer-motion";
import { createElement, forwardRef, useEffect, useRef, type ReactNode, type RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const dragDouble = vi.hoisted(() => {
  type Handler = (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;
  return {
    handlers: new Map<Element, { onDragStart?: Handler; onDrag?: Handler; onDragEnd?: Handler }>(),
    reducedMotion: false,
    mobile: false,
    animate: vi.fn(async () => undefined),
    scope: { current: null as Element | null },
  };
});

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  type DragHandler = (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;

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
        dragDouble.handlers.set(element, {
          onDragStart: onDragStart as DragHandler | undefined,
          onDrag: onDrag as DragHandler | undefined,
          onDragEnd: onDragEnd as DragHandler,
        });
        return () => { dragDouble.handlers.delete(element); };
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

import type { GameAction } from "../../../adapter/types.ts";
import { holdFlightVeil } from "../../../animation/presenters/flightVeilHold.ts";
import { abandonPendingDispatches } from "../../../game/dispatch.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore, nextGameSessionGeneration } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

const HAND_CARD = 302;
type DragHandler = (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;

const pan = (offset: { x: number; y: number }): PanInfo => ({
  point: { x: 500 + offset.x, y: 500 + offset.y },
  offset,
  delta: { x: 0, y: 0 },
  velocity: { x: 0, y: 0 },
}) as unknown as PanInfo;

const pointer = (type: string): MouseEvent | TouchEvent | PointerEvent =>
  ({ type, pointerId: 1 }) as unknown as PointerEvent;

const PRIMARY = { pointerId: 1, isPrimary: true, button: 0 };
const contact = { ...PRIMARY, pointerType: "mouse" };

let adapter = buildEngineAdapterMock();

function handlersFor(element: Element) {
  const handlers = dragDouble.handlers.get(element);
  if (handlers === undefined || handlers.onDragStart === undefined
    || handlers.onDrag === undefined || handlers.onDragEnd === undefined) {
    throw new Error("the surface registered no drag handlers");
  }
  return handlers as { onDragStart: DragHandler; onDrag: DragHandler; onDragEnd: DragHandler };
}

/** Let the release's async settlement finish. */
async function settle(): Promise<void> {
  await act(async () => {
    for (let i = 0; i < 8; i += 1) await Promise.resolve();
  });
}

function setup(): { action: GameAction; card: HTMLElement } {
  const action: GameAction = { type: "CastSpell", data: { object_id: HAND_CARD, card_id: HAND_CARD, targets: [] } };
  const bolt = gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Lightning Bolt").build();
  const state = gameStateFactory
    .withPlayers({ id: 0, hand: [HAND_CARD], graveyard: [] }, 1)
    .withObjects(bolt)
    .inPhase("PreCombatMain")
    .build();
  adapter = buildEngineAdapterMock(state);
  usePreferencesStore.setState({
    spellPaymentMode: "auto",
    handSort: "none",
    confirmActivations: false,
    animationSpeedMultiplier: 1,
  });
  useGameStore.setState({
    gameMode: "local",
    adapter,
    gameState: state,
    waitingFor: state.waiting_for,
    legalActions: [action],
    legalActionsByObject: { [String(HAND_CARD)]: [action] },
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
    isDragging: false,
    mobileHandGesture: null,
    cardGestureHoldOwners: new Set(),
    draggingGestureOwners: new Set(),
    cardCarrySettleOwners: new Set(),
    cardReturnPreviewOwners: new Set(),
  });
  const { container } = render(<PlayerHand />);
  return {
    action,
    card: container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_CARD}"]`)!,
  };
}

beforeEach(() => {
  abandonPendingDispatches();
  dragDouble.handlers.clear();
  dragDouble.animate.mockClear();
  dragDouble.scope.current = null;
  dragDouble.mobile = false;
  dragDouble.reducedMotion = false;
  useAnimationStore.getState().clearQueue();
});

afterEach(() => {
  cleanup();
  dragDouble.handlers.clear();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.clearAllMocks();
});

describe("drag from a card returning from a cancelled cast", () => {
  it.each(["mouse", "touch"])("lets the press that ends Lightning Bolt's return drag to cast once (%s)", async (pointerType) => {
    const { action, card } = setup();
    let release!: () => void;
    const complete = vi.fn(() => release());
    act(() => { release = holdFlightVeil(HAND_CARD, { kind: "cancelled-cast-return", complete }); });
    try {
      expect(card).toHaveClass("opacity-0!");
      expect(card).not.toHaveStyle({ visibility: "hidden" });

      const press = { ...PRIMARY, pointerType };
      fireEvent.pointerDown(card, press);
      expect(complete).toHaveBeenCalledOnce();
      expect(flightVeilCovers(useAnimationStore.getState(), HAND_CARD, "Hand")).toBe(false);
      expect(card).not.toHaveClass("opacity-0!");

      // Motion's pan callbacks for the same press, not a second pointerdown.
      const handlers = handlersFor(card);
      const flick = pan({ x: 0, y: -120 });
      act(() => handlers.onDragStart(pointer("pointerdown"), pan({ x: 0, y: 0 })));
      act(() => handlers.onDrag(pointer("pointermove"), flick));
      fireEvent.pointerUp(card, press);
      act(() => handlers.onDragEnd(pointer("pointerup"), flick));
      fireEvent.click(card, { detail: 1 });
      await settle();
      expect(adapter.submitAction.mock.calls.map(([submitted]) => submitted)).toEqual([action]);
    } finally {
      act(release);
    }
  });

  it("keeps full concealment while a regular hold shares the card with the cancel return", () => {
    const { card } = setup();
    let releaseReturn!: () => void;
    const complete = vi.fn(() => releaseReturn());
    let releaseAll!: () => void;
    act(() => {
      releaseReturn = holdFlightVeil(HAND_CARD, { kind: "cancelled-cast-return", complete });
      releaseAll = holdFlightVeil(HAND_CARD);
    });
    try {
      expect(card).toHaveStyle({ visibility: "hidden" });
      fireEvent.pointerDown(card, contact);
      expect(complete).not.toHaveBeenCalled();
      expect(card).toHaveStyle({ visibility: "hidden" });
    } finally {
      act(() => {
        releaseAll();
        releaseReturn();
      });
    }
    expect(card).not.toHaveStyle({ visibility: "hidden" });
  });
});
