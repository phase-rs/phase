import { act, cleanup, fireEvent, render, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PanInfo } from "framer-motion";

import { usePreviewDismiss } from "../../../hooks/usePreviewDismiss.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { hoverOwner, useUiStore } from "../../../stores/uiStore.ts";
import { dispatchAction, dispatchActionWithOutcome } from "../../../game/dispatch.ts";
import type { GameAction } from "../../../adapter/types.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { RETURN_SETTLE_FALLBACK_MS } from "../../../hooks/useCardGesture.ts";
import { afterReorderFlight, forgetReorderFlights } from "../../../hooks/useRestingHover.ts";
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
  return {
    ...actual,
    dispatchAction: vi.fn(async () => undefined),
    dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" as const })),
  };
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
    const card = props["data-hand-card"] ?? props["data-zone-fan-card"];
    if (card !== undefined && typeof id === "number") {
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

/** Lift, move to the release offset and let go: one whole production gesture.
 * `whileLifted` runs between the move and the release. */
function drag(id: number, at: PanInfo, whileLifted?: () => void) {
  const handlers = dragHandlers.get(id);
  if (!handlers?.dragStart || !handlers.drag || !handlers.dragEnd) throw new Error(`no drag handlers for ${id}`);
  act(() => {
    handlers.dragStart!(pointer("pointerdown"), pan(at.point.x, at.point.y));
    handlers.drag!(pointer("pointermove"), at);
  });
  if (whileLifted) act(whileLifted);
  act(() => {
    handlers.dragEnd!(pointer("pointerup"), at);
  });
}

beforeEach(() => {
  // A desktop viewport: the hand expands on a click and the perspective seat is
  // allowed to act.
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 900 });
  vi.mocked(dispatchAction).mockClear();
  vi.mocked(dispatchActionWithOutcome).mockClear();
  // The test DOM's hit test always finds nothing, which a hover rest reads as a miss. Without one it
  // takes the card to be there.
  Object.defineProperty(document, "elementFromPoint", { configurable: true, writable: true, value: undefined });
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  forgetReorderFlights();
  Reflect.deleteProperty(document, "elementFromPoint");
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

  it("reorders a drag that rose 48px above the peek, short of a play", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;

    // Grabbed at y 548, released 48px higher: above the fan, under the play line.
    drag(HAND[0], pan(500, 500, -48));

    expect(dispatchAction).toHaveBeenCalledWith(
      { type: "ReorderHand", data: { order: [HAND[1], HAND[2], HAND[0]] } },
      0,
    );
  });

  describe("a dropped order the engine has not answered yet", () => {
    const shown = (container: HTMLElement) =>
      [...container.querySelectorAll("[data-hand-card]")].map((card) => Number(card.getAttribute("data-object-id")));
    const dropped = [HAND[1], HAND[2], HAND[0]];
    const commit = (order: number[]) => {
      const state = useGameStore.getState().gameState!;
      useGameStore.setState({
        gameState: { ...state, players: state.players.map((p) => (p.id === 0 ? { ...p, hand: order } : p)) },
      });
    };
    function drop() {
      const answers: { resolve: () => void; reject: (error: Error) => void }[] = [];
      vi.mocked(dispatchAction).mockImplementation(() => new Promise<void>((resolve, reject) => answers.push({ resolve, reject })));
      setHand();
      const { container } = render(<PlayerHand slimBar />);
      container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
      drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
      return { container, answers };
    }
    const { animationSpeedMultiplier } = usePreferencesStore.getState();
    afterEach(() => {
      vi.mocked(dispatchAction).mockImplementation(async () => undefined);
      usePreferencesStore.setState({ animationSpeedMultiplier });
    });

    it("is shown at once, and stays when the engine takes it", async () => {
      const { container, answers } = drop();
      expect(shown(container)).toEqual(dropped);
      expect(useGameStore.getState().gameState!.players[0].hand).toEqual(HAND);
      await act(async () => { commit(dropped); answers[0].resolve(); });
      expect(shown(container)).toEqual(dropped);
    });

    it.each(["resolves without it", "rejects it"] as const)("goes back when the engine %s", async (how) => {
      const { container, answers } = drop();
      await act(async () => {
        if (how === "rejects it") answers[0].reject(new Error("refused"));
        else answers[0].resolve();
      });
      expect(shown(container)).toEqual(HAND);
    });

    it("gives way at once when the hand changes in the meantime", () => {
      const { container } = drop();
      act(() => commit([HAND[0], HAND[2]]));
      // The card that left still fades out in the fan.
      expect(shown(container).filter((id) => id !== HAND[1])).toEqual([HAND[0], HAND[2]]);
      // For good: the same cards again are a new hand.
      act(() => commit([...HAND]));
      expect(shown(container)).toEqual(HAND);
    });

    it.each([1, 0])("waits for the answer to an older drop, which does not end it, at animation speed %s", async (speed) => {
      usePreferencesStore.setState({ animationSpeedMultiplier: speed });
      const { container, answers } = drop();
      drag(HAND[1], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
      const second = [HAND[2], HAND[0], HAND[1]];
      expect(shown(container)).toEqual(second);
      // Sent now, the dispatch queue would throw it away as soon as the first order is in.
      expect(dispatchAction).toHaveBeenCalledTimes(1);
      await act(async () => { commit(dropped); answers[0].resolve(); });
      expect(shown(container)).toEqual(second);
      expect(dispatchAction).toHaveBeenLastCalledWith({ type: "ReorderHand", data: { order: second } }, 0);
      await act(async () => { commit(second); answers[1].resolve(); });
      expect(shown(container)).toEqual(second);
      expect(dispatchAction).toHaveBeenCalledTimes(2);
    });
  });

  it.each(["the card leaves the hand", "every hand is gone"] as const)("lets hover go on when %s while the dropped card is on its way", async (how) => {
    // The flight itself never reports an end.
    dragDouble.animate.mockImplementation(() => new Promise(() => {}));
    try {
      setHand();
      const { container, unmount } = render(<PlayerHand slimBar />);
      container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
      drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
      const hovered = vi.fn();
      expect(afterReorderFlight(hovered), "a card is on its way").not.toBeNull();
      act(() => {
        const state = useGameStore.getState().gameState!;
        if (how === "every hand is gone") unmount();
        else useGameStore.setState({ gameState: { ...state, players: state.players.map((p) => (p.id === 0 ? { ...p, hand: HAND.slice(1) } : p)) } });
      });
      await vi.waitFor(() => expect(hovered).toHaveBeenCalledOnce(), { timeout: 3000 });
      expect(afterReorderFlight(() => {})).toBeNull();
    } finally {
      dragDouble.animate.mockImplementation(async () => undefined);
    }
  });

  it.each(["waits for the flight", "is still dwelling"] as const)(
    "ends the flight and the hover that %s when another game starts and the card stays on screen",
    async (when) => {
    // Nothing but the new game ends the flight: the clock of the fallback moves only when told to.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    dragDouble.animate.mockImplementation(() => new Promise(() => {}));
    const { gameSessionGeneration } = useGameStore.getState();
    let restoreSpies: (() => void) | undefined;
    try {
      setHand();
      const { container } = render(<PlayerHand slimBar />);
      container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
      const card = container.querySelector(`[data-hand-card][data-object-id="${HAND[0]}"]`)!;
      dragDouble.animate.mockClear();
      drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
      await vi.waitFor(() => expect(dragDouble.animate).toHaveBeenCalled());
      const second = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND[1]}"]`)!;
      const secondLayer = second.closest<HTMLElement>("[data-hand-peek]")!;
      const added = vi.spyOn(window, "addEventListener");
      const removed = vi.spyOn(window, "removeEventListener");
      restoreSpies = () => { added.mockRestore(); removed.mockRestore(); };
      // The next card enters while the dropped card is on its way, and waits for it to land
      // (or is still dwelling, before its 16 ms timer fires).
      fireEvent.pointerEnter(second, { pointerType: "mouse", pointerId: 9, buttons: 0, clientX: 260, clientY: 460 });
      if (when === "waits for the flight") act(() => vi.advanceTimersByTime(30));
      const listeners = added.mock.calls.filter(([type, , capture]) =>
        capture === true && ["pointermove", "pointerout", "pointercancel"].includes(type));
      expect(listeners, "a pending hover follows the pointer").toHaveLength(3);
      expect(secondLayer, "and has not rested yet").toHaveAttribute("data-hand-peek", "resting");
      const hovered = vi.fn();
      expect(afterReorderFlight(hovered), "a card is on its way").not.toBeNull();
      act(() => useGameStore.setState({ gameSessionGeneration: gameSessionGeneration + 1 }));
      for (const args of listeners) expect(removed).toHaveBeenCalledWith(...args);
      // Advancing time would lift it if its timer or wait outlived the reset.
      Object.defineProperty(document, "elementFromPoint", {
        configurable: true,
        writable: true,
        value: () => container.querySelector(`[data-hand-card][data-object-id="${HAND[1]}"]`) ?? second,
      });
      expect(container.querySelector(`[data-hand-card][data-object-id="${HAND[0]}"]`), "React keeps the card").toBe(card);
      expect(afterReorderFlight(() => {}), "hover is free at once").toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(2 * RETURN_SETTLE_FALLBACK_MS); });
      expect(hovered, "the old game's hover").not.toHaveBeenCalled();
      expect(secondLayer, "the waiting hover never fires").toHaveAttribute("data-hand-peek", "resting");
      // A fresh hover, by another pointer, settles at once.
      fireEvent.pointerEnter(second, { pointerType: "mouse", pointerId: 10, buttons: 0, clientX: 260, clientY: 460 });
      act(() => vi.advanceTimersByTime(100));
      expect(secondLayer, "a fresh hover works").toHaveAttribute("data-hand-peek", "active");
    } finally {
      restoreSpies?.();
      useGameStore.setState({ gameSessionGeneration });
      dragDouble.animate.mockImplementation(async () => undefined);
    }
    },
  );

  it.each([
    ["stays over the card face", true],
    ["moves out onto the board", false],
    ["finds the board at landing", false],
  ] as const)(
    "decides a slim hover by the pointer once a reordered card lands when it %s",
    async (where, lifts) => {
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      let land: (() => void) | undefined;
      dragDouble.animate.mockImplementation(() => new Promise((resolve) => { land = () => resolve(undefined); }));
      try {
        setHand();
        const { container } = render(<PlayerHand slimBar />);
        container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
        dragDouble.animate.mockClear();
        drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
        const card = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND[1]}"]`)!;
        const layer = card.closest<HTMLElement>("[data-hand-peek]")!;
        const face = card.querySelector<HTMLElement>("[data-hand-card-face]")!;
        expect(layer.contains(face), "the hit is a descendant of the hover surface").toBe(true);
        // Hit test by where the pointer is: only the face's box finds the face, anywhere else the board.
        const hit = (x: number, y: number) => (x >= 200 && x <= 300 && y >= 400 && y <= 540 ? face : document.body);
        const hitTest = (value: typeof hit | (() => Element)) => Object.defineProperty(document, "elementFromPoint", {
          configurable: true, writable: true, value,
        });
        hitTest(hit);
        const mouse = { pointerType: "mouse", pointerId: 9, buttons: 0 };
        // The card enters while the reordered card is still on its way; its dwell fires on a miss.
        fireEvent.pointerEnter(card, { ...mouse, clientX: 260, clientY: 460 });
        hitTest(() => document.body);
        act(() => vi.advanceTimersByTime(30));
        expect(layer, "the card waits for the flight").toHaveAttribute("data-hand-peek", "resting");
        if (where === "moves out onto the board") {
          fireEvent.pointerMove(document.body, { ...mouse, clientX: 600, clientY: 8 });
        }
        if (where !== "finds the board at landing") hitTest(hit);
        await vi.waitFor(() => expect(dragDouble.animate).toHaveBeenCalled());
        expect(land, "the return animation started").toBeDefined();
        await act(async () => {
          land!();
          await Promise.resolve();
        });
        act(() => vi.advanceTimersByTime(20));
        expect(layer, "the pointer decides the hover when the flight lands")
          .toHaveAttribute("data-hand-peek", lifts ? "active" : "resting");
      } finally {
        dragDouble.animate.mockImplementation(async () => undefined);
      }
    },
  );

  it("lifts the next card as usual after a card is dropped back in its own slot", () => {
    vi.useFakeTimers();
    // The way home never reports an end.
    dragDouble.animate.mockImplementation(() => new Promise(() => {}));
    try {
      setHand();
      const { container } = render(<PlayerHand slimBar />);
      container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
      // Right of every other card, where the last one already is.
      drag(HAND[2], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
      expect(dispatchAction).not.toHaveBeenCalled();
      const next = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND[1]}"]`)!;
      fireEvent.pointerEnter(next, { pointerType: "mouse", pointerId: 1, buttons: 0 });
      act(() => vi.advanceTimersByTime(100));
      expect(next.closest("[data-hand-peek]")).toHaveAttribute("data-hand-peek", "active");
    } finally {
      dragDouble.animate.mockImplementation(async () => undefined);
    }
  });

  it("sends a new game's order although the old game's answer is still on its way", async () => {
    const answers: (() => void)[] = [];
    vi.mocked(dispatchAction).mockImplementation(() => new Promise<void>((resolve) => { answers.push(resolve); }));
    const { gameSessionGeneration } = useGameStore.getState();
    try {
      setHand();
      const { container } = render(<PlayerHand slimBar />);
      container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
      drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
      act(() => useGameStore.setState({ gameSessionGeneration: gameSessionGeneration + 1 }));
      const shown = () => [...container.querySelectorAll("[data-hand-card]")].map((card) => Number(card.getAttribute("data-object-id")));
      expect(shown()).toEqual(HAND);
      drag(HAND[1], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
      const second = [HAND[0], HAND[2], HAND[1]];
      expect(dispatchAction).toHaveBeenLastCalledWith({ type: "ReorderHand", data: { order: second } }, 0);
      await act(async () => { answers[0](); });
      expect(shown()).toEqual(second);
      expect(dispatchAction).toHaveBeenCalledTimes(2);
    } finally {
      useGameStore.setState({ gameSessionGeneration });
      vi.mocked(dispatchAction).mockImplementation(async () => undefined);
    }
  });

  it.each(["the hand changed and changed back", "the hand is gone"] as const)("sends no waiting order after %s", async (how) => {
    let answer = () => {};
    vi.mocked(dispatchAction).mockImplementation(() => new Promise<void>((resolve) => { answer = resolve; }));
    setHand();
    const { container, unmount } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
    drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
    drag(HAND[1], pan(500, BAND_ABOVE_RESTING_PEEK, -20));
    if (how === "the hand is gone") unmount();
    else {
      for (const hand of [[HAND[0], HAND[2]], [...HAND]]) {
        const state = useGameStore.getState().gameState!;
        act(() => useGameStore.setState({ gameState: { ...state, players: state.players.map((p) => (p.id === 0 ? { ...p, hand } : p)) } }));
      }
    }
    await act(async () => { answer(); });
    expect(dispatchAction).toHaveBeenCalledTimes(1);
    vi.mocked(dispatchAction).mockImplementation(async () => undefined);
  });

  it("plays an eligible card released just past the play line, above the hand", async () => {
    setHand();
    const action = { type: "CastSpell", data: { object_id: HAND[0], card_id: HAND[0], targets: [] } } as GameAction;
    useGameStore.setState({ legalActions: [action], legalActionsByObject: { [HAND[0]]: [action] } });
    const { container } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;

    // 66px up: 2px past the play line, so neither a reorder nor a return.
    drag(HAND[0], pan(500, 500, -66));

    expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith(action);
    expect(dispatchAction).not.toHaveBeenCalled();
    await act(async () => {});
  });

  it.each([
    ["hand", "stay"], ["wing", "stay"], ["hand", "leave"], ["wing", "leave"],
    ["hand", "inspect"], ["wing", "inspect"], ["hand", "expired"], ["wing", "expired"],
    ["hand", "grace"], ["wing", "grace"], ["hand", "compact"], ["wing", "compact"],
  ] as const)("hands a touch hold back to a %s hover on release: %s", (surface, action) => {
    if (action === "compact") {
      Object.defineProperty(window, "innerHeight", { configurable: true, value: 480 });
    }
    setHand();
    const forest = gameObjectFactory.withId(HAND[1]).inHand().named("Forest").build();
    const island = gameObjectFactory.withId(HAND[0]).inHand().named("Island").build();
    const wing = gameObjectFactory.withId(501).inGraveyard().named("Think Twice").build();
    const land = gameObjectFactory.withId(502).onBattlefield().named("Forest").build();
    const state = useGameStore.getState().gameState!;
    const cast = { type: "CastSpell", data: { object_id: wing.id, card_id: wing.id, targets: [] } } as GameAction;
    useGameStore.setState({
      gameState: {
        ...state,
        players: state.players.map((p, i) => i === 0 ? { ...p, graveyard: [wing.id] } : p),
        battlefield: [land.id],
        objects: { ...state.objects, [land.id]: land, [wing.id]: wing, [forest.id]: forest, [island.id]: island },
      },
      legalActions: [cast],
      legalActionsByObject: { [wing.id]: [cast] },
    });
    const { container } = render(<PlayerHand slimBar={action !== "compact"} />);
    const card = (id: number) => container.querySelector<HTMLElement>(`[data-object-id="${id}"]`)!;
    const held = card(forest.id);
    const target = card(surface === "hand" ? island.id : wing.id);
    const finger = { pointerType: "touch", pointerId: 7, isPrimary: true, button: 0, clientX: 150, clientY: 480 };
    const mouse = { pointerType: "mouse", pointerId: 1, buttons: 0, clientX: 500, clientY: 570 };
    vi.useFakeTimers();
    fireEvent.pointerDown(held, finger);
    act(() => vi.advanceTimersByTime(650));
    expect(useUiStore.getState().inspectedObjectId).toBe(forest.id);
    if (action === "expired" || action === "grace") {
      // PermanentCard issues these requests on mouse enter and leave.
      act(() => useUiStore.getState().inspectObject(land.id));
      expect(useUiStore.getState().inspectedObjectId).toBe(land.id);
      act(() => useUiStore.getState().leaveInspect(land.id));
      if (action === "expired") {
        act(() => vi.advanceTimersByTime(100));
        expect(useUiStore.getState().inspectedObjectId).toBeNull();
      }
    }
    fireEvent.pointerEnter(target, mouse);
    if (action === "compact") fireEvent.mouseEnter(target);
    const query = document.querySelector.bind(document);
    const probe = vi.spyOn(document, "querySelector").mockImplementation((selector: string) =>
      action === "grace" && selector === "[data-card-hover]:hover" ? target : query(selector),
    );
    act(() => vi.advanceTimersByTime(700));
    probe.mockRestore();
    if (action !== "compact") expect(target.closest("[data-hand-peek]")).toHaveAttribute("data-hand-peek", "active");
    expect(useUiStore.getState().touchHoldObjectId).toBe(forest.id);
    if (action === "grace") expect(useUiStore.getState().inspectedObjectId).toBe(land.id);
    else if (action !== "expired") expect(useUiStore.getState().inspectedObjectId).toBe(forest.id);
    if (action === "leave") fireEvent.pointerLeave(target, mouse);
    if (action === "inspect") act(() => useUiStore.getState().inspectObjectSticky(HAND[2]));
    fireEvent.pointerUp(held, finger);
    act(() => vi.advanceTimersByTime(700));
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    const hovered = surface === "hand" ? island.id : wing.id;
    expect(useUiStore.getState().inspectedObjectId).toBe(action === "leave" ? null : action === "inspect" ? HAND[2] : hovered);
    if (action === "stay" || action === "expired") expect(useUiStore.getState().previewSticky).toBe(false);
    act(() => useUiStore.getState().dismissPreview());
  });

  it("keeps Forest held after resting the mouse on Think Twice and short-dragging it", async () => {
    setHand();
    const forest = gameObjectFactory.withId(HAND[1]).inHand().named("Forest").build();
    const wing = gameObjectFactory.withId(501).inGraveyard().named("Think Twice").build();
    const state = useGameStore.getState().gameState!;
    const cast = { type: "CastSpell", data: { object_id: wing.id, card_id: wing.id, targets: [] } } as GameAction;
    useGameStore.setState({
      gameState: {
        ...state,
        players: state.players.map((p, i) => i === 0 ? { ...p, graveyard: [wing.id] } : p),
        objects: { ...state.objects, [wing.id]: wing, [forest.id]: forest },
      },
      legalActions: [cast],
      legalActionsByObject: { [wing.id]: [cast] },
    });
    const { container } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
    const held = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${forest.id}"]`)!;
    const target = container.querySelector<HTMLElement>("[data-zone-fan-card]")!;
    const finger = { pointerType: "touch", pointerId: 7, isPrimary: true, button: 0, clientX: 150, clientY: 480 };
    vi.useFakeTimers();
    fireEvent.pointerDown(held, finger);
    act(() => vi.advanceTimersByTime(650));
    expect(useUiStore.getState().touchHoldObjectId).toBe(forest.id);
    fireEvent.pointerEnter(target, { pointerType: "mouse", pointerId: 1, buttons: 0, clientX: 500, clientY: 570 });
    act(() => vi.advanceTimersByTime(700));
    drag(wing.id, pan(500, BAND_ABOVE_RESTING_PEEK, -10));
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    expect(useUiStore.getState().inspectedObjectId).toBe(forest.id);
    expect(useUiStore.getState().touchHoldObjectId).toBe(forest.id);
    fireEvent.pointerUp(held, finger);
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    vi.useRealTimers();
  });

  it.each(["hand", "wing"] as const)("leaves another card's touch hold alone when a %s card is dragged", (dragged) => {
    setHand();
    const wing = gameObjectFactory.withId(501).inExile().named("Plot Card").build();
    const state = useGameStore.getState().gameState!;
    const cast = { type: "CastSpell", data: { object_id: wing.id, card_id: wing.id, targets: [] } } as GameAction;
    useGameStore.setState({
      gameState: { ...state, objects: { ...state.objects, [wing.id]: wing }, exile: [wing.id] },
      legalActions: [cast],
      legalActionsByObject: { [wing.id]: [cast] },
    });
    const { container } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
    const inspect = (id: number) =>
      useUiStore.getState().inspectObjectSticky(id, undefined, "cursor", undefined, "playerHand", hoverOwner(id));
    act(() => {
      inspect(HAND[1]);
      useUiStore.getState().beginTouchHold(HAND[1]);
    });
    const id = dragged === "hand" ? HAND[0] : wing.id;
    vi.useFakeTimers();
    // A short drag: it springs home, or reorders the hand, and plays nothing.
    // The release schedules a deferred preview clear, so let it run.
    const shortDrag = () => {
      drag(id, pan(500, BAND_ABOVE_RESTING_PEEK, -10));
      act(() => vi.advanceTimersByTime(200));
    };

    shortDrag();

    expect(useUiStore.getState().touchHoldObjectId).toBe(HAND[1]);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);

    // A later deliberate inspection survives the next drag too.
    act(() => inspect(HAND[2]));
    shortDrag();

    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[2]);
    expect(useUiStore.getState().deliberateInspection?.id).toBe(HAND[2]);

    // Even when the finger lifts while the other card is still in the air.
    drag(id, pan(500, BAND_ABOVE_RESTING_PEEK, -10), () => {
      vi.advanceTimersByTime(200);
      useUiStore.getState().endTouchHold(HAND[1]);
    });
    act(() => vi.advanceTimersByTime(200));

    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[2]);
    expect(useUiStore.getState().deliberateInspection?.id).toBe(HAND[2]);
    vi.useRealTimers();
  });

  it("drops the old hover pose on a refused drag without waiting for pointerleave", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    const card = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND[1]}"]`)!;
    const layer = card.closest("[data-hand-peek]")!;
    vi.useFakeTimers();
    fireEvent.pointerEnter(card, { pointerType: "mouse", pointerId: 1, buttons: 0 });
    act(() => vi.advanceTimersByTime(100));
    expect(layer).toHaveAttribute("data-hand-peek", "active");
    // Pointer capture can keep the moving card under the pointer all the
    // way through release. Its return destination must already be home.
    drag(HAND[1], pan(500, 100, -450));
    expect(layer).toHaveAttribute("data-hand-peek", "resting");
  });

  it("keeps another card's held view when the dragged card is refused", () => {
    // A card with no engine offer, flicked past the play line.
    setHand();
    render(<PlayerHand />);
    act(() => {
      useUiStore.getState().inspectObjectSticky(
        HAND[1], undefined, "cursor", undefined, "playerHand", hoverOwner(HAND[1]),
      );
      useUiStore.getState().beginTouchHold(HAND[1]);
    });

    drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK - 200, -250));

    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBeGreaterThan(0);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);
  });

  it("keeps a held inspection across a mouse leave during refusal, then hands it back", async () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    const card = (id: number) => container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
    const held = card(HAND[1]);
    const target = card(HAND[2]);
    const finger = { pointerType: "touch", pointerId: 7, isPrimary: true, button: 0, clientX: 150, clientY: 480 };
    const mouse = { pointerType: "mouse", pointerId: 1, buttons: 0, clientX: 500, clientY: 570 };
    vi.useFakeTimers();
    fireEvent.pointerDown(held, finger);
    act(() => vi.advanceTimersByTime(650));
    drag(HAND[0], pan(500, 100, -450));
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBeGreaterThan(0);
    fireEvent.pointerEnter(held, mouse);
    fireEvent.mouseEnter(held);
    fireEvent.pointerLeave(held, mouse);
    fireEvent.mouseLeave(held);
    fireEvent.pointerEnter(target, mouse);
    await act(async () => { await vi.advanceTimersByTimeAsync(2500); });
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    expect(useUiStore.getState().touchHoldObjectId).toBe(HAND[1]);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);
    expect(useUiStore.getState().deliberateInspection?.id).toBe(HAND[1]);
    fireEvent.pointerUp(held, finger);
    act(() => vi.advanceTimersByTime(700));
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[2]);
  });

  it.each(["stay", "leave", "inspect", "unmount"])("rechecks a touch handoff when a refusal ends: %s", async (action) => {
    setHand();
    const { container, unmount } = render(<PlayerHand slimBar />);
    const card = (id: number) => container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
    const held = card(HAND[1]);
    const target = card(HAND[2]);
    const finger = { pointerType: "touch", pointerId: 7, isPrimary: true, button: 0, clientX: 150, clientY: 480 };
    const mouse = { pointerType: "mouse", pointerId: 1, buttons: 0, clientX: 500, clientY: 570 };
    vi.useFakeTimers();
    fireEvent.pointerDown(held, finger);
    act(() => vi.advanceTimersByTime(650));
    drag(HAND[0], pan(500, 100, -450));
    fireEvent.pointerEnter(target, mouse);
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBeGreaterThan(0);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);
    fireEvent.pointerUp(held, finger);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    if (action === "leave") fireEvent.pointerLeave(target, mouse);
    if (action === "inspect") act(() => useUiStore.getState().inspectObjectSticky(HAND[0]));
    if (action === "unmount") unmount();
    await act(async () => { await vi.advanceTimersByTimeAsync(2500); });
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    expect(useUiStore.getState().inspectedObjectId).toBe(action === "stay" ? HAND[2] : action === "inspect" ? HAND[0] : null);
    act(() => useUiStore.getState().dismissPreview());
  });

  it("keeps a hold that finishes opening while another card is dragged and refused", async () => {
    setHand();
    const { container } = render(<PlayerHand />);
    const held = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND[1]}"]`)!;
    const finger = { pointerType: "touch", pointerId: 7, isPrimary: true, button: 0, clientX: 150, clientY: 480 };
    vi.useFakeTimers();
    fireEvent.pointerDown(held, finger);
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();

    // The long press fires with the other card already in the air.
    drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK - 200, -250), () => vi.advanceTimersByTime(600));

    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBeGreaterThan(0);
    expect(useUiStore.getState().touchHoldObjectId).toBe(HAND[1]);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);

    // Once the refusal has settled nothing holds previews back, so it shows.
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    expect(useUiStore.getState().cardCarrySettleOwners.size).toBe(0);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);

    fireEvent.pointerUp(held, finger);
    act(() => vi.advanceTimersByTime(200));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  describe("below 1024px, with a finger scrubbing the hand", () => {
    const finger = { pointerType: "touch", pointerId: 7, isPrimary: true, button: 0, clientX: 150, clientY: 480 };
    const mouse = { pointerType: "mouse", pointerId: 1, isPrimary: true, button: 0 };

    function holdACard() {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: 820 });
      setHand(true);
      const wing = gameObjectFactory.withId(501).inExile().named("Plot Card").build();
      const state = useGameStore.getState().gameState!;
      const cast = { type: "CastSpell", data: { object_id: wing.id, card_id: wing.id, targets: [] } } as GameAction;
      useGameStore.setState({
        gameState: { ...state, objects: { ...state.objects, [wing.id]: wing }, exile: [wing.id] },
        legalActions: [cast],
        legalActionsByObject: { [wing.id]: [cast] },
      });
      const { container } = render(<PlayerHand />);
      const card = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND[1]}"]`)!;
      const rect = { left: 100, right: 200, top: 400, bottom: 540, width: 100, height: 140, x: 100, y: 400, toJSON: () => ({}) } as DOMRect;
      for (const node of [card, ...card.querySelectorAll<HTMLElement>("*")]) node.getBoundingClientRect = () => rect;
      vi.useFakeTimers();
      fireEvent.pointerDown(card, finger);
      act(() => vi.advanceTimersByTime(400));
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);
      return { container, card, wing };
    }

    it.each(["mouse", "pen"])("keeps the held card through a %s's short drag of a wing", (pointerType) => {
      const { container, card, wing } = holdACard();

      fireEvent.pointerDown(container.querySelector(`[data-zone-fan-card][data-object-id="${wing.id}"]`)!, { ...mouse, pointerType });
      // Held still past the long-press delay once the drag is under way.
      drag(wing.id, pan(500, BAND_ABOVE_RESTING_PEEK, -10), () => vi.advanceTimersByTime(600));
      act(() => vi.advanceTimersByTime(200));

      expect(useUiStore.getState().touchHoldObjectId).toBe(HAND[1]);
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);
      expect(useUiStore.getState().mobileHandGesture?.objectId).toBe(HAND[1]);

      fireEvent.pointerUp(card, finger);
      act(() => vi.advanceTimersByTime(200));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(useUiStore.getState().mobileHandGesture).toBeNull();
    });

    it("drops a compact hand hover when the same card becomes a phone scrub surface", () => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: 1100 });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: 480 });
      setHand();
      const { container } = render(<PlayerHand />);
      const card = (id: number) => container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
      const previous = card(HAND[0]);
      vi.useFakeTimers();
      fireEvent.pointerEnter(previous, mouse);
      fireEvent.mouseEnter(previous);
      act(() => vi.advanceTimersByTime(600));
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND[0]);
      act(() => {
        Object.defineProperty(window, "innerWidth", { configurable: true, value: 820 });
        window.dispatchEvent(new Event("resize"));
      });
      expect(card(HAND[0])).toBe(previous);
      fireEvent.pointerLeave(previous, mouse);
      fireEvent.mouseLeave(previous);
      const held = card(HAND[1]);
      held.getBoundingClientRect = () => new DOMRect(100, 400, 100, 140);
      fireEvent.pointerDown(held, finger);
      act(() => vi.advanceTimersByTime(400));
      expect(useUiStore.getState().touchHoldObjectId).toBe(HAND[1]);
      fireEvent.pointerUp(held, finger);
      act(() => vi.advanceTimersByTime(600));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });

    it.each(["wait", "inspect"])("retires a delayed compact handoff on switching to phone layout: %s", (action) => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: 1100 });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: 480 });
      setHand();
      const { container } = render(<PlayerHand />);
      const card = (id: number) => container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
      const previous = window.matchMedia;
      const delay = usePreferencesStore.getState().cardPreviewHoverDelayMs;
      vi.useFakeTimers();
      try {
        window.matchMedia = ((query: string) => query === "(hover: hover)"
          ? { matches: true, media: query } : previous.call(window, query)) as typeof window.matchMedia;
        usePreferencesStore.setState({ cardPreviewHoverDelayMs: 1000 });
        const held = card(HAND[1]);
        const target = card(HAND[0]);
        fireEvent.pointerDown(held, finger);
        act(() => vi.advanceTimersByTime(650));
        fireEvent.pointerEnter(target, mouse);
        fireEvent.mouseEnter(target);
        fireEvent.pointerUp(held, finger);
        expect(useUiStore.getState().inspectedObjectId).toBeNull();
        expect(useUiStore.getState().isPreviewShownOrPending()).toBe(true);
        if (action === "inspect") act(() => useUiStore.getState().inspectObjectSticky(HAND[2]));
        act(() => {
          Object.defineProperty(window, "innerWidth", { configurable: true, value: 820 });
          window.dispatchEvent(new Event("resize"));
        });
        fireEvent.pointerLeave(target, mouse);
        fireEvent.mouseLeave(target);
        act(() => vi.advanceTimersByTime(1500));
        expect(useUiStore.getState().inspectedObjectId).toBe(action === "inspect" ? HAND[2] : null);
      } finally {
        window.matchMedia = previous;
        usePreferencesStore.setState({ cardPreviewHoverDelayMs: delay });
        act(() => useUiStore.getState().dismissPreview());
      }
    });

    it("starts a fresh hover after a compact to phone to slim round trip", () => {
      const resize = (width: number, height: number) => act(() => {
        Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
        Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
        window.dispatchEvent(new Event("resize"));
      });
      resize(1100, 480);
      setHand();
      const view = render(<PlayerHand />);
      const card = (id: number) => view.container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
      const target = card(HAND[0]);
      const pointer = { ...mouse, buttons: 0 };
      vi.useFakeTimers();
      fireEvent.pointerEnter(target, pointer);
      fireEvent.mouseEnter(target);
      act(() => vi.advanceTimersByTime(600));
      resize(820, 480);
      fireEvent.pointerLeave(target, pointer);
      fireEvent.mouseLeave(target);
      resize(1366, 1024);
      view.rerender(<PlayerHand slimBar />);
      expect(card(HAND[0])).toBe(target);
      expect(target.closest("[data-hand-peek]")).toHaveAttribute("data-hand-peek", "resting");
      const held = card(HAND[1]);
      fireEvent.pointerDown(held, finger);
      act(() => vi.advanceTimersByTime(650));
      expect(useUiStore.getState().touchHoldObjectId).toBe(HAND[1]);
      fireEvent.pointerEnter(target, pointer);
      act(() => vi.advanceTimersByTime(100));
      fireEvent.pointerUp(held, finger);
      act(() => vi.advanceTimersByTime(600));
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND[0]);
    });

    it.each([10, 100])("retires a companion hover after %ims across a slim layout switch", (delay) => {
      setHand(true);
      const view = render(<PlayerHand slimBar />);
      const companion = view.container.querySelector<HTMLElement>("[data-companion-fan-card]")!;
      vi.useFakeTimers();
      fireEvent.pointerEnter(companion, { ...mouse, buttons: 0 });
      act(() => vi.advanceTimersByTime(delay));
      if (delay === 100) expect(companion.closest("[data-hand-peek]")).toHaveAttribute("data-hand-peek", "active");
      view.rerender(<PlayerHand />);
      fireEvent.pointerLeave(companion, mouse);
      view.rerender(<PlayerHand slimBar />);
      act(() => vi.advanceTimersByTime(100));
      expect(companion.closest("[data-hand-peek]")).toHaveAttribute("data-hand-peek", "resting");
      expect(view.container.querySelector("[data-companion-hold-patch]")).toBeNull();
    });

    it("resumes a narrow wing mouse preview when a finger stops scrubbing", () => {
      const { container, card, wing } = holdACard();
      const target = container.querySelector<HTMLElement>("[data-zone-fan-card]")!;
      fireEvent.pointerEnter(target, mouse);
      fireEvent.mouseEnter(target);
      act(() => vi.advanceTimersByTime(650));
      expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);
      fireEvent.pointerUp(card, finger);
      act(() => vi.advanceTimersByTime(650));
      expect(useUiStore.getState().inspectedObjectId).toBe(wing.id);
      expect(useUiStore.getState().previewSticky).toBe(false);
    });

    it("retires the scrub owner without losing a newer wing mouse inspection", () => {
      const { container, card, wing } = holdACard();
      const target = container.querySelector<HTMLElement>("[data-zone-fan-card]")!;
      fireEvent.pointerEnter(target, mouse);
      fireEvent.mouseEnter(target);
      fireEvent.pointerDown(target, mouse);
      act(() => vi.advanceTimersByTime(650));
      expect(useUiStore.getState().previewSticky).toBe(true);
      expect(useUiStore.getState().inspectedObjectId).toBe(wing.id);
      fireEvent.pointerUp(card, finger);
      expect(useUiStore.getState().touchHoldObjectId).toBeNull();
      expect(useUiStore.getState().mobileHandGesture).toBeNull();
      expect(useUiStore.getState().inspectedObjectId).toBe(wing.id);
      fireEvent.pointerUp(target, mouse);
      fireEvent.pointerLeave(target, mouse);
      fireEvent.mouseLeave(target);
      act(() => vi.advanceTimersByTime(100));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      fireEvent.pointerEnter(target, mouse);
      fireEvent.mouseEnter(target);
      act(() => vi.advanceTimersByTime(600));
      expect(useUiStore.getState().inspectedObjectId).toBe(wing.id);
      expect(useUiStore.getState().previewSticky).toBe(false);
    });

    it("leaves the newer wing pen hold intact when the original scrub ends", () => {
      const { container, card, wing } = holdACard();
      const target = container.querySelector<HTMLElement>(`[data-zone-fan-card][data-object-id="${wing.id}"]`)!;
      const pen = { ...mouse, pointerType: "pen", pointerId: 8 };
      fireEvent.pointerDown(target, pen);
      act(() => vi.advanceTimersByTime(650));
      expect(useUiStore.getState().touchHoldObjectId).toBe(wing.id);
      fireEvent.pointerUp(card, finger);
      expect(useUiStore.getState().mobileHandGesture).toBeNull();
      expect(useUiStore.getState().touchHoldObjectId).toBe(wing.id);
      expect(useUiStore.getState().inspectedObjectId).toBe(wing.id);
      fireEvent.pointerUp(target, pen);
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    });

    it("lets a mouse press the companion without ending the hold", () => {
      const { container } = holdACard();
      const companion = container.querySelector<HTMLElement>("[data-companion-fan-card]")!;
      // The app's outside-press dismissal is part of this path.
      const probe = document.elementFromPoint;
      document.elementFromPoint = () => companion;
      renderHook(() => usePreviewDismiss());
      act(() => vi.advanceTimersByTime(1));

      fireEvent.pointerDown(companion, mouse);
      document.elementFromPoint = probe;

      expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);
    });

    it("still ends the hold when a second finger lands on a wing", () => {
      const { container, wing } = holdACard();

      fireEvent.pointerDown(container.querySelector(`[data-zone-fan-card][data-object-id="${wing.id}"]`)!,
        { ...finger, pointerId: 8, isPrimary: false });

      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });
  });

  it.each([
    { name: "keeps a newer inspection when the finger lifts before the clear runs", left: null, shown: HAND[2] },
    { name: "still closes the shown card when the pointer leaves it", left: HAND[2], shown: null },
  ])("$name", ({ left, shown }) => {
    setHand();
    const inspect = (id: number) =>
      useUiStore.getState().inspectObjectSticky(id, undefined, "cursor", undefined, "playerHand", hoverOwner(id));
    vi.useFakeTimers();
    inspect(HAND[1]);
    useUiStore.getState().beginTouchHold(HAND[1]);
    inspect(HAND[2]);

    // Another card's release clears with no owner; a leave names the card left.
    if (left == null) useUiStore.getState().inspectObject(null);
    else useUiStore.getState().leaveInspect(left);
    if (left == null) useUiStore.getState().endTouchHold(HAND[1]);
    vi.advanceTimersByTime(200);

    expect(useUiStore.getState().inspectedObjectId).toBe(shown);
  });

  it("keeps the held card's view when a mouse leaves that same card", () => {
    setHand();
    vi.useFakeTimers();
    useUiStore.getState().inspectObjectSticky(HAND[1], undefined, "cursor", undefined, "playerHand", hoverOwner(HAND[1]));
    useUiStore.getState().beginTouchHold(HAND[1]);

    useUiStore.getState().leaveInspect(HAND[1]);
    vi.advanceTimersByTime(200);

    expect(useUiStore.getState().inspectedObjectId).toBe(HAND[1]);
  });

  it("still ends the dragged card's own touch hold", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    container.querySelector<HTMLElement>("[data-player-hand]")!.getBoundingClientRect = surfaceRect;
    act(() => {
      useUiStore.getState().inspectObjectSticky(HAND[0], undefined, "cursor", undefined, "playerHand", hoverOwner(HAND[0]));
      useUiStore.getState().beginTouchHold(HAND[0]);
    });

    drag(HAND[0], pan(500, BAND_ABOVE_RESTING_PEEK, -10));

    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("does not turn a flick above the resting peek into a reorder", () => {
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
