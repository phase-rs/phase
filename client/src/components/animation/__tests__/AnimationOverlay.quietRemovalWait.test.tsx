import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState } from "../../../adapter/types.ts";
import type { QuietRemoval } from "../../../animation/presenters/types.ts";
import { cancelDrawFlights, director } from "../../../animation/director.ts";
import { isDrawEffect } from "../../../animation/cardDrawFlights.ts";
import { resetDrawApproachEstimate } from "../../../animation/drawApproach.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";

const motion = vi.hoisted(() => ({ reduced: false }));
const activeBox = vi.hoisted(() => ({ boxes: [] as QuietRemoval[] }));

vi.mock("../MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../QuietRemovalAnimation.tsx", async () => {
  const React = await import("react");
  return {
    QuietRemovalAnimation: ({ box }: { box: QuietRemoval }) => {
      React.useEffect(() => {
        activeBox.boxes.push(box);
        box.start();
      }, [box]);
      return React.createElement("div", { "data-quiet-removal": box.look });
    },
  };
});
vi.mock("../ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("../../../animation/choreography/index.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../animation/choreography/index.ts")>();
  return {
    ...actual,
    presentEffect: (
      effect: Parameters<typeof actual.presentEffect>[0],
      context: Parameters<typeof actual.presentEffect>[1],
    ) => effect.event.type === "CounterAdded" ? false : actual.presentEffect(effect, context),
  };
});

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motion.reduced,
}));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const ELVES = 21;
const FOREST = 22;
const DRAWN = 31;

/** Lantern of the Lost: "Exile all cards from all graveyards, then draw a card."
 *  Ten graveyard cards cap the exile wave at 400 + 800 = 1200 ms. */
const LANTERN_WAVE: readonly (readonly [number, string])[] = [
  [ELVES, "Llanowar Elves"],
  [FOREST, "Forest"],
  [23, "Island"],
  [24, "Mountain"],
  [25, "Plains"],
  [26, "Swamp"],
  [27, "Sol Ring"],
  [28, "Grizzly Bears"],
  [29, "Lightning Bolt"],
  [30, "Giant Growth"],
];

/** Bojuka Bog: "When Bojuka Bog enters, exile target player's graveyard." */
function bogExile(): GameEvent[] {
  return [ELVES, FOREST].map((object_id): GameEvent => ({
    type: "ZoneChanged", data: { object_id, from: "Graveyard", to: "Exile" },
  }));
}

const card = (
  id: number,
  name: string,
  zone: "Graveyard" | "Exile" | "Library" | "Hand",
  visible = true,
): GameObject =>
  gameObjectFactory.withId(id).named(name).params({ zone, display_visible_to_viewer: visible }).build();

function states(): { pre: GameState; post: GameState } {
  const pre = buildGameState({
    objects: buildObjectMap(
      card(ELVES, "Llanowar Elves", "Graveyard"),
      card(FOREST, "Forest", "Graveyard"),
    ),
  });
  const post = buildGameState({
    objects: buildObjectMap(
      card(ELVES, "Llanowar Elves", "Exile"),
      card(FOREST, "Forest", "Exile"),
    ),
  });
  return { pre, post };
}

function graveyardPile(rect: DOMRect, ids: readonly number[] = [ELVES, FOREST]) {
  const pile = document.createElement("div");
  pile.setAttribute("data-graveyard-pile", "0");
  pile.setAttribute("data-grouped-ids", ids.join(" "));
  pile.getBoundingClientRect = () => rect;
  Object.defineProperty(pile, "offsetWidth", { configurable: true, value: rect.width });
  Object.defineProperty(pile, "offsetHeight", { configurable: true, value: rect.height });
  document.body.append(pile);
  return pile;
}

function hud() {
  const seat = document.createElement("div");
  seat.setAttribute("data-player-hud", "0");
  seat.getBoundingClientRect = () => new DOMRect(700, 600, 120, 32);
  document.body.append(seat);
}

type MotionQuery = EventTarget & { matches: boolean };

function stubMotionQuery(): MotionQuery {
  const query = new EventTarget() as MotionQuery;
  Object.defineProperty(query, "matches", { configurable: true, get: () => motion.reduced });
  vi.stubGlobal("matchMedia", () => query);
  return query;
}

function fireReducedMotion(query: MotionQuery): void {
  query.dispatchEvent(Object.assign(new Event("change"), { matches: true }));
}

function handSurface() {
  const hand = document.createElement("div");
  hand.setAttribute("data-player-hand", "");
  hand.setAttribute("data-draw-hand", "0");
  Object.defineProperty(hand, "offsetWidth", { configurable: true, value: 1000 });
  hand.getBoundingClientRect = () => new DOMRect(0, 500, 1000, 227);
  document.body.append(hand);
  // Lay out the inert prediction row the way the real fan lays out its slots.
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this === hand) return new DOMRect(0, 500, 1000, 227);
    const row = this.parentElement;
    if (row?.style.position === "absolute" && row.parentElement === hand) {
      Object.defineProperty(this, "offsetWidth", { configurable: true, value: 64 });
      Object.defineProperty(this, "offsetHeight", { configurable: true, value: 90 });
      return new DOMRect(420, 520, 64, 90);
    }
    return new DOMRect(0, 0, 0, 0);
  });
}

function lanternStates(): { pre: GameState; post: GameState } {
  const pre = gameStateFactory
    .withPlayers({ id: 0, hand: [], library: [DRAWN] }, 1)
    .withObjects(
      ...LANTERN_WAVE.map(([id, name]) => card(id, name, "Graveyard")),
      card(DRAWN, "Opt", "Library", false),
    )
    .build();
  const post = gameStateFactory
    .withPlayers({ id: 0, hand: [DRAWN], library: [] }, 1)
    .withObjects(
      ...LANTERN_WAVE.map(([id, name]) => card(id, name, "Exile")),
      card(DRAWN, "Opt", "Hand"),
    )
    .build();
  return { pre, post };
}

function lanternEvents(extra: GameEvent[] = []): GameEvent[] {
  return [
    ...extra,
    ...LANTERN_WAVE.map(([object_id]): GameEvent => ({
      type: "ZoneChanged", data: { object_id, from: "Graveyard", to: "Exile" },
    })),
    { type: "ZoneChanged", data: { object_id: DRAWN, from: "Library", to: "Hand" } },
    { type: "CardDrawn", data: { object_id: DRAWN, player_id: 0, nth_in_turn: 1, nth_in_step: 1 } },
  ];
}

async function playLantern({ extraEvents = [] }: { extraEvents?: GameEvent[] } = {}) {
  const { pre, post } = lanternStates();
  const steps = normalizeEvents(lanternEvents(extraEvents), {
    preEventState: pre,
    postEventState: post,
    quietRemovalPresentation: "classic",
  });
  expect(steps).toHaveLength(1);
  expect(steps[0].duration).toBe(1200);
  expect(steps[0].effects.find(isDrawEffect)?.duration).toBe(450);
  useUiStore.setState({ handFilter: "none" });
  graveyardPile(new DOMRect(-400, 100, 80, 120), LANTERN_WAVE.map(([id]) => id));
  hud();
  handSurface();
  act(() => {
    useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
  });
  const { container, rerender, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
  let run!: Promise<void>;
  await act(async () => {
    run = director.play({ steps, snapshotSeq: 1, state: post });
  });
  return { container, rerender, unmount, run };
}

beforeEach(() => {
  resetDrawApproachEstimate();
  vi.useFakeTimers();
  motion.reduced = false;
  activeBox.boxes.length = 0;
  useAnimationStore.getState().clearQueue();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
  });
});

afterEach(() => {
  cancelPresentationTails();
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function playBog({
  presentation = "classic",
}: {
  presentation?: "classic" | "webgl" | "instant";
} = {}) {
  const { pre, post } = states();
  const steps = normalizeEvents(bogExile(), { quietRemovalPresentation: presentation });
  expect(steps[0].duration).toBeGreaterThan(0);
  act(() => {
    useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
  });
  const { container, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
  let run!: Promise<void>;
  await act(async () => {
    run = director.play({ steps, snapshotSeq: 1, state: post });
  });
  return { container, unmount, run };
}

describe("AnimationOverlay quiet removal wait", () => {
  it.each([
    ["no surface at all", false],
    ["an off-screen graveyard pile", true],
  ])("adds no wait for Bojuka Bog exiles with %s", async (_, offScreen) => {
    if (offScreen) graveyardPile(new DOMRect(-400, 100, 80, 120));
    const { container, unmount, run } = await playBog();
    try {
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      expect(container.querySelector("[data-quiet-removal]")).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it("adds no wait when reduced motion skips the Classic departure", async () => {
    motion.reduced = true;
    graveyardPile(new DOMRect(-400, 100, 80, 120));
    const { container, unmount, run } = await playBog();
    try {
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      expect(container.querySelector("[data-quiet-removal]")).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it("adds no wait at speed zero", async () => {
    graveyardPile(new DOMRect(-400, 100, 80, 120));
    hud();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const { pre, post } = states();
    const steps = normalizeEvents(bogExile(), { quietRemovalPresentation: "classic" });
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { container, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    try {
      let run!: Promise<void>;
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      expect(container.querySelector("[data-quiet-removal]")).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it("adds no wait for an instant presentation", async () => {
    graveyardPile(new DOMRect(-400, 100, 80, 120));
    const { pre, post } = states();
    const steps = normalizeEvents(bogExile(), { quietRemovalPresentation: "instant" });
    expect(steps[0].duration).toBe(0);
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { container, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    try {
      let run!: Promise<void>;
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      expect(container.querySelector("[data-quiet-removal]")).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it("keeps a non-removal effect's duration when its presenter returns false", async () => {
    // A +1/+1 counter is neither a quiet removal nor a board flight, and owns no hit landing.
    const steps = normalizeEvents([
      { type: "CounterAdded", data: { object_id: ELVES, counter_type: "+1/+1", count: 1 } },
    ]);
    const duration = steps[0].duration;
    expect(duration).toBeGreaterThan(0);
    const { pre, post } = states();
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    try {
      let run!: Promise<void>;
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      await act(async () => { await vi.advanceTimersByTimeAsync(duration - 1); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it("ends the quiet wait when reduced motion turns on mid-batch and keeps a non-quiet effect's time", async () => {
    graveyardPile(new DOMRect(-400, 100, 80, 120));
    hud();
    const events: GameEvent[] = [
      ...bogExile(),
      { type: "LifeChanged", data: { player_id: 0, amount: 3 } },
    ];
    const steps = normalizeEvents(events, { quietRemovalPresentation: "classic" });
    expect(steps).toHaveLength(1);
    expect(steps[0].duration).toBe(490);
    const { pre, post } = states();
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { rerender, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    try {
      let run!: Promise<void>;
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      expect(activeBox.boxes).toHaveLength(2);
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();

      motion.reduced = true;
      rerender(<AnimationOverlay containerRef={containerRef} />);

      // The quiet cues end at once; the 300 ms LifeChanged keeps its own time.
      await act(async () => { await vi.advanceTimersByTimeAsync(199); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it("waits for the shown departure when a visible anchor paints it", async () => {
    graveyardPile(new DOMRect(-400, 100, 80, 120));
    hud();
    const { pre, post } = states();
    const steps = normalizeEvents(bogExile(), { quietRemovalPresentation: "classic" });
    expect(steps[0].duration).toBe(490);
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { container, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    try {
      let run!: Promise<void>;
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      expect(container.querySelector("[data-quiet-removal='exile']")).not.toBeNull();
      expect(activeBox.boxes).toHaveLength(2);
      await act(async () => { await vi.advanceTimersByTimeAsync(489); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();
      act(() => { for (const box of activeBox.boxes) box.complete(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it.each(["quiet-first", "draw-first"] as const)(
    "settles a Lantern of the Lost step as soon as reduced motion cancels both cues (%s)",
    async (order) => {
      const query = stubMotionQuery();
      const { rerender, unmount, run } = await playLantern();
      try {
        expect(activeBox.boxes).toHaveLength(LANTERN_WAVE.length);
        expect(document.querySelector("[data-hand-draw-flight]"), "the draw flew").not.toBeNull();
        await act(async () => { await vi.advanceTimersByTimeAsync(100); });
        expect(useAnimationStore.getState().activeStep).not.toBeNull();

        motion.reduced = true;
        if (order === "quiet-first") rerender(<AnimationOverlay containerRef={containerRef} />);
        fireReducedMotion(query);
        if (order === "draw-first") rerender(<AnimationOverlay containerRef={containerRef} />);

        // Well before both the 450 ms draw and the 1200 ms exile wave.
        await act(async () => { await vi.advanceTimersByTimeAsync(1); });
        expect(useAnimationStore.getState().activeStep).toBeNull();
        await act(async () => { await run; });
      } finally {
        unmount();
      }
    },
  );

  it("does not restore the Lantern of the Lost exile wave wait when the draw drops after the quiet cues ended", async () => {
    const { unmount, run } = await playLantern();
    try {
      expect(document.querySelector("[data-hand-draw-flight]"), "the draw flew").not.toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      act(() => { for (const box of activeBox.boxes) box.complete(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();

      act(() => { cancelDrawFlights(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it("keeps a longer plain effect's remaining wait when the Lantern quiet wave and draw are cancelled", async () => {
    const lifeGain: GameEvent = { type: "LifeChanged", data: { player_id: 0, amount: 3 } };
    const { unmount, run } = await playLantern({ extraEvents: [lifeGain] });
    try {
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      act(() => {
        for (const box of activeBox.boxes) box.complete();
        cancelDrawFlights();
      });
      // The 300 ms plain effect keeps its own remaining 200 ms.
      await act(async () => { await vi.advanceTimersByTimeAsync(199); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });
});
