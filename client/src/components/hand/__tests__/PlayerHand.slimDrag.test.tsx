import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PanInfo } from "framer-motion";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({
    src: "card.png",
    isLoading: false,
    isRotated: false,
    isFlip: false,
    rungs: [],
    advanceFailedSource: () => undefined,
    ownerFace: null,
  }),
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

// The drag session cannot run in the test DOM, so capture the handlers the
// production card passes to Framer and invoke them directly. The handlers are
// production code; only the pointer plumbing that would call them is stubbed.
vi.mock("../../../game/dispatch.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../game/dispatch.ts")>();
  return { ...actual, dispatchAction: vi.fn() };
});

const dragDouble = vi.hoisted(() => ({
  scope: { current: null as Element | null },
  animate: vi.fn(async () => undefined),
}));

const dragHandlers = vi.hoisted(() => new Map<number, {
  dragStart?: (event: unknown, info: PanInfo) => void;
  drag?: (event: unknown, info: PanInfo) => void;
  dragEnd?: (event: unknown, info: PanInfo) => void;
}>());

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  const React = await import("react");
  const Div = React.forwardRef<HTMLDivElement, Record<string, unknown>>((props, ref) => {
    const id = props["data-object-id"];
    if (props["data-hand-card"] !== undefined && typeof id === "number") {
      dragHandlers.set(id, {
        dragStart: props.onDragStart as (event: unknown, info: PanInfo) => void,
        drag: props.onDrag as (event: unknown, info: PanInfo) => void,
        dragEnd: props.onDragEnd as (event: unknown, info: PanInfo) => void,
      });
    }
    return React.createElement(actual.motion.div as React.ElementType, { ...props, ref });
  });
  const motion = new Proxy(actual.motion, {
    get: (target, key, receiver) => (key === "div" ? Div : Reflect.get(target, key, receiver)),
  });
  // The return/refusal animations are the gesture's, not this contract; the
  // test DOM has no animation clock, so they are stubbed to their completion.
  return { ...actual, motion, useAnimate: () => [dragDouble.scope, dragDouble.animate] };
});

const HAND = [401, 402, 403];
const HAND_BOTTOM = 600;
const BAND_ABOVE_RESTING_PEEK = HAND_BOTTOM - 25;

function setHand(companion = false) {
  const mine = HAND.map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
  const state = gameStateFactory
    .withPlayers({ id: 0, hand: HAND }, 1)
    .withObjects(...mine)
    .activePlayer(0)
    .inPhase("PreCombatMain")
    .priority(0)
    .build();
  if (companion) {
    state.players[0].companion = {
      card: { card: { name: "Lurrus" }, count: 1 },
      used: false,
    };
  }
  useGameStore.setState({
    gameMode: "local",
    gameState: state,
    waitingFor: state.waiting_for,
    spellCosts: {},
    legalActions: [],
    legalActionsByObject: {},
  });
}

function surfaceRect(): DOMRect {
  return {
    bottom: HAND_BOTTOM,
    height: HAND_BOTTOM,
    left: 0,
    right: 1200,
    top: 0,
    width: 1200,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect;
}

function pan(x: number, y: number, offsetY = 0): PanInfo {
  return {
    point: { x, y },
    delta: { x: 0, y: 0 },
    offset: { x: 0, y: offsetY },
    velocity: { x: 0, y: 0 },
  } as PanInfo;
}

/** A pointer event stub: the hook reads only the id, never a coordinate. */
const pointer = (type: string) => ({ type, pointerId: 1 }) as unknown as PointerEvent;

/** Lift, move to the release offset and let go: one whole production gesture. */
function drag(id: number, at: PanInfo) {
  const handlers = dragHandlers.get(id);
  if (!handlers?.dragStart || !handlers.drag || !handlers.dragEnd) throw new Error(`no drag handlers for ${id}`);
  act(() => {
    handlers.dragStart!(pointer("pointerdown"), pan(at.point.x, at.point.y));
    handlers.drag!(pointer("pointermove"), at);
    handlers.dragEnd!(pointer("pointerup"), at);
  });
}

beforeEach(() => {
  // A desktop viewport: the hand expands on a click and the perspective seat is
  // allowed to act.
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 900 });
  vi.mocked(dispatchAction).mockClear();
});

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameMode: null, gameState: null, waitingFor: null, spellCosts: {}, legalActions: [], legalActionsByObject: {} });
  useUiStore.setState({ inspectedObjectId: null, previewSticky: false, touchHoldObjectId: null });
});

describe("slim hand drag band", () => {
  it("reorders a sideways drag grabbed in the strip an expanded hand raises", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    const surface = container.querySelector<HTMLElement>("[data-player-hand]")!;
    surface.getBoundingClientRect = surfaceRect;
    fireEvent.click(surface);

    // Above the resting peek but inside the 50px the expanded fan lifts.
    drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, 40));

    expect(dispatchAction).toHaveBeenCalledWith(
      { type: "ReorderHand", data: { order: [HAND[1], HAND[2], HAND[0]] } },
      0,
    );
  });

  it("reorders a sideways drag grabbed on a lifted card, above the collapsed band", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;

    // Rose 20px, short of a play: a reorder, wherever the band's top edge is.
    drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -20));

    expect(dispatchAction).toHaveBeenCalledWith(
      { type: "ReorderHand", data: { order: [HAND[1], HAND[2], HAND[0]] } },
      0,
    );
  });

  it("does not reorder a drag that rose off the hand, short of a play", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;

    // Grabbed at y 550, released 50px higher: off the fan, so nothing is sent.
    drag(HAND[0], pan(500, 500, -50));

    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("still casts a release above the resting peek while the hand is collapsed", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;

    // The same point is outside the collapsed hand's visible band, so it is a
    // play, not a reorder: the raise is what expands the band, not a constant.
    drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -100));

    expect(dispatchAction).not.toHaveBeenCalled();
  });
});

describe("slim hand touch action", () => {
  it("covers the whole fan, companion included, while the slim bar draws it", () => {
    setHand(true);
    const { container, unmount } = render(<PlayerHand slimBar />);
    const surface = container.querySelector<HTMLElement>("[data-player-hand]")!;
    expect(surface.classList.contains("touch-none")).toBe(true);
    // The companion's own drag is started from `dragControls` too, so it must
    // sit under the container that owns the `touch-action`.
    const companion = document.querySelector("[data-fan-edge]");
    expect(companion).not.toBeNull();
    expect(surface.contains(companion)).toBe(true);

    unmount();
    const classic = render(<PlayerHand />);
    expect(
      classic.container.querySelector<HTMLElement>("[data-player-hand]")!.classList.contains("touch-none"),
    ).toBe(false);
  });
});
