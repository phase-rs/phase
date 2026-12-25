import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { director } from "../../../animation/director.ts";
import { PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, usePreventionCues } from "../../../animation/preventionCues.ts";
import { CARD_SLAM_FLIGHT_MS } from "../../../animation/types.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { PermanentCard } from "../../board/PermanentCard.tsx";
import { buildLegalActionsResult, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";
import type { ParticleCanvasHandle } from "../ParticleCanvas.tsx";

const particles = vi.hoisted(() => ({
  explosion: vi.fn(),
  projectile: vi.fn(),
  damageFlash: vi.fn(),
  playerDamage: vi.fn(),
  healEffect: vi.fn(),
  summonBurst: vi.fn(),
  blockClash: vi.fn(),
  attackBurst: vi.fn(),
  slamImpact: vi.fn(),
  forgeStrike: vi.fn(),
  forgeHeat: vi.fn(),
  damageFlurry: vi.fn(),
}) satisfies ParticleCanvasHandle);

vi.mock("../ParticleCanvas.tsx", async () => {
  // This factory is hoisted above the file's imports, so React can only be
  // reached through a dynamic import here.
  const { forwardRef, useImperativeHandle } = await import("react");
  return {
    ParticleCanvas: forwardRef<ParticleCanvasHandle>((_props, ref) => {
      useImperativeHandle(ref, () => particles);
      return null;
    }),
  };
});

const motionPreferences = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motionPreferences.reduced,
}));

const slammed = vi.hoisted(() => ({ cancel: vi.fn() }));
vi.mock("../CardSlamAnimation.tsx", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../CardSlamAnimation.tsx")>()),
  cancelCardSlams: slammed.cancel,
}));

const X = 7;
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const elves = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1);

function seedCast() {
  currentSnapshot.set(X, new DOMRect(40, 600, 63, 88));
  const event = { type: "SpellCast", data: { card_id: X, controller: 0, object_id: X } } as const;
  act(() => {
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(elves.inHand().build()) }),
    });
    useAnimationStore.getState().setAnimationNewState(
      buildGameState({
        objects: buildObjectMap(elves.params({ zone: "Stack" }).build()),
      }),
    );
    useAnimationStore
      .getState()
      .enqueueSteps([{ effects: [{ event, duration: 500 }], duration: 500 }], 1);
  });
  return event;
}

beforeEach(() => {
  motionPreferences.reduced = false;
  currentSnapshot.clear();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
  });
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  currentSnapshot.clear();
  vi.clearAllMocks();
});

it.each(["normal", "reduced motion", "speed zero"] as const)(
  "a Classic hand-to-exile removal only covers a hidden card at normal pace (%s)", (mode) => {
    // Llanowar Elves — “{T}: Add {G}.”
    motionPreferences.reduced = mode === "reduced motion";
    if (mode === "speed zero") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const hud = document.createElement("div");
    hud.dataset.playerHud = "4";
    hud.getBoundingClientRect = () => new DOMRect(300, 120, 120, 32);
    document.body.append(hud);
    try {
      const hiddenElves = elves.ownedBy(4).params({ display_visible_to_viewer: false });
      const event: GameEvent = { type: "ZoneChanged", data: { object_id: X, from: "Hand", to: "Exile" } };
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hiddenElves.inHand().build()) }) });
      useAnimationStore.getState().setAnimationNewState(buildGameState({ objects: buildObjectMap(hiddenElves.inExile().build()) }));
      const seq = useGameStore.getState().lastCommittedSeq + 1;
      useAnimationStore.getState().enqueueSteps(normalizeEvents([event]), seq);
      const { container } = render(<AnimationOverlay containerRef={containerRef} />);
      const box = container.querySelector("[data-quiet-removal='exile']");
      if (mode === "normal") expect(box).toHaveTextContent("Hidden card");
      else expect(box).toBeNull();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(mode === "normal");
      act(() => director.skip("all"));
      expect(container.querySelector("[data-quiet-removal]")).toBeNull();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
    } finally {
      hud.remove();
    }
  },
);

describe("AnimationOverlay re-render", () => {
  it("does not present an active step again when the overlay re-renders", () => {
    const event = seedCast();

    const { rerender } = render(<AnimationOverlay containerRef={containerRef} />);
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    expect(document.querySelector("[data-board-card-flight]")).toBeNull();
    act(() => useGameStore.getState().commitEngineSnapshot({
      state: useAnimationStore.getState().animationNewState!, seq: 1, legalResult: buildLegalActionsResult(),
    }, { events: [event], presentedEvents: [event] }));
    const flight = document.querySelector("[data-board-card-flight]");
    expect(flight).not.toBeNull();

    rerender(<AnimationOverlay containerRef={containerRef} />);

    expect([...document.querySelectorAll("[data-board-card-flight]")]).toEqual([flight]);
  });

  it("lets live swings finish when the last step simply ends", () => {
    seedCast();
    render(<AnimationOverlay containerRef={containerRef} />);
    slammed.cancel.mockClear();

    act(() => useAnimationStore.getState().advanceStep());
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(slammed.cancel).not.toHaveBeenCalled();

    // Clearing a queue that has already drained still ends them.
    act(() => useAnimationStore.getState().clearQueue());
    expect(slammed.cancel).toHaveBeenCalled();
  });

  it("ends every lifted swing with its run, its session and its unmount", () => {
    seedCast();
    const view = render(<AnimationOverlay containerRef={containerRef} />);
    slammed.cancel.mockClear();

    act(() => useAnimationStore.getState().clearQueue());
    expect(slammed.cancel).toHaveBeenCalled();

    slammed.cancel.mockClear();
    act(() =>
      useGameStore.setState((state) => ({
        gameSessionGeneration: state.gameSessionGeneration + 1,
      })),
    );
    expect(slammed.cancel).toHaveBeenCalled();

    slammed.cancel.mockClear();
    view.unmount();
    expect(slammed.cancel).toHaveBeenCalled();
  });
});

describe("settled P/T mounted one-shot ownership", () => {
  // Giant Growth: "Target creature gets +3/+3 until end of turn."
  // Ephemerate: "Exile target creature you control, then return it to the battlefield under its owner's control.\nRebound (If you cast this spell from your hand, exile it as it resolves. At the beginning of your next upkeep, you may cast this card from exile without paying its mana cost.)"
  // Grizzly Bears is textless. Snapshots below are the two public stack boundaries, not client rules.
  const growth = (id = 70, incarnation = 0, power = 5): GameEvent => JSON.parse(JSON.stringify({
    type: "PowerToughnessChanged", data: { object_id: id, incarnation, kind: "BoundaryPresentation",
      power, toughness: power, power_delta: 3, toughness_delta: 3 },
  })) as GameEvent;
  const bear = (id = 70, incarnation = 0) => Object.assign(
    gameObjectFactory.withId(id).named("Grizzly Bears").creature(2, 2).onBattlefield().build(), { incarnation },
  );
  type LiveHandle = { element: HTMLElement; frames: Keyframe[]; duration: number; animation: Animation };
  let handles: LiveHandle[];
  let priorAnimate: PropertyDescriptor | undefined;
  function commit(incarnation = 0) {
    useGameStore.getState().commitEngineSnapshot({
      state: gameStateFactory.withObjects(bear(70, incarnation), bear(71)).build(),
      legalResult: buildLegalActionsResult(), seq: useGameStore.getState().lastCommittedSeq + 1,
    }, { events: [] });
  }
  function enqueue(...events: GameEvent[]) {
    useAnimationStore.getState().enqueueSteps(normalizeEvents(events), 1);
  }
  function board() {
    commit();
    return render(<><PermanentCard objectId={70} /><PermanentCard objectId={71} /><AnimationOverlay containerRef={containerRef} /></>);
  }
  beforeEach(() => {
    vi.useFakeTimers(); handles = [];
    priorAnimate = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
    Object.defineProperty(HTMLElement.prototype, "animate", { configurable: true, value: function(this: HTMLElement, frames: Keyframe[], timing: KeyframeAnimationOptions) {
      const animation = { onfinish: null, oncancel: null, cancel: vi.fn(() => clearTimeout(timer)) } as unknown as Animation;
      const duration = Number(timing.duration);
      const timer = setTimeout(() => animation.onfinish?.call(animation, new Event("finish") as AnimationPlaybackEvent), duration);
      handles.push({ element: this, frames, duration, animation }); return animation;
    } });
  });
  afterEach(() => {
    cleanup(); vi.useRealTimers(); vi.restoreAllMocks();
    if (priorAnimate) Object.defineProperty(HTMLElement.prototype, "animate", priorAnimate);
    else Reflect.deleteProperty(HTMLElement.prototype, "animate");
  });

  it("captures the queued step once across active quality and pace changes, then presents later genuine events", () => {
    board();
    const presented = vi.spyOn(director, "presented");
    const subscribe = vi.spyOn(useGameStore, "subscribe");
    const observed = vi.spyOn(MutationObserver.prototype, "observe");
    const disconnected = vi.spyOn(MutationObserver.prototype, "disconnect");
    act(() => enqueue(growth()));
    const original = handles.slice();
    expect(original.map(h => h.duration)).toEqual([900, 700]);
    const step = useAnimationStore.getState().activeStep;
    const watches = [subscribe.mock.calls.length, observed.mock.calls.length];
    act(() => vi.advanceTimersByTime(50));
    act(() => usePreferencesStore.getState().setVfxQuality("minimal"));
    expect(useAnimationStore.getState().activeStep).toBe(step);
    expect(handles).toEqual(original);
    expect([subscribe.mock.calls.length, observed.mock.calls.length]).toEqual(watches);
    expect(presented).toHaveBeenCalledTimes(1);
    act(() => vi.advanceTimersByTime(100));
    expect(useAnimationStore.getState().activeStep).toBeNull();
    act(() => commit());
    expect(original.every(h => vi.mocked(h.animation.cancel).mock.calls.length === 0)).toBe(true);
    act(() => vi.advanceTimersByTime(550));
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(1);
    expect(disconnected).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(200));
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(0);
    expect(disconnected).toHaveBeenCalledTimes(1);
    act(() => enqueue(growth()));
    expect(handles).toHaveLength(4);
    expect(handles[3].frames[0]).toHaveProperty("outline");
    // A second genuine step on the very same occurrence is not deduplicated.
    act(() => vi.advanceTimersByTime(150));
    act(() => enqueue(growth()));
    expect(handles).toHaveLength(6);
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(2);
    // Minimal effects keep both numbers still, so the second one starts a row lower.
    expect([...document.querySelectorAll<HTMLElement>("[data-pt-float]")].map(l => l.style.top)).toEqual(["0px", "32px"]);
  });

  it("keeps the number to the end of its tail when the commit replaces the pumped card's element (stack split)", () => {
    const view = board();
    const disconnected = vi.spyOn(MutationObserver.prototype, "disconnect");
    act(() => enqueue(growth()));
    expect(handles.map(h => h.duration)).toEqual([900, 700]);
    act(() => vi.advanceTimersByTime(150));
    expect(useAnimationStore.getState().activeStep).toBeNull();
    // The commit re-renders the board: the pumped object is still live but its element is gone from the document.
    view.rerender(<>{false}<PermanentCard objectId={71} /><AnimationOverlay containerRef={containerRef} /></>);
    act(() => commit());
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(1);
    expect(vi.mocked(handles[0].animation.cancel)).not.toHaveBeenCalled();
    // The halo belongs to the element that is gone, so it ends at the commit.
    expect(vi.mocked(handles[1].animation.cancel)).toHaveBeenCalledTimes(1);
    act(() => vi.advanceTimersByTime(550));
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(1);
    expect(disconnected).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(200));
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(0);
    expect(disconnected).toHaveBeenCalledTimes(1);
  });

  it("natural promotion/drain and same-occurrence commits preserve tails; successor commits retire only the old Bear", () => {
    board();
    const presented = vi.spyOn(director, "presented");
    act(() => enqueue(growth()));
    const first = useAnimationStore.getState().activeStep;
    act(() => enqueue(growth(71)));
    const second = useAnimationStore.getState().queue[0];
    expect(second).toBeDefined();
    expect(second).not.toBe(first);
    expect(handles).toHaveLength(2);
    expect(presented).toHaveBeenCalledTimes(1);
    act(() => vi.advanceTimersByTime(150));
    expect(useAnimationStore.getState().activeStep).toBe(second);
    expect(handles).toHaveLength(4);
    expect(presented.mock.calls[1][0]).toBe(second);
    expect(handles.slice(0, 2).every(h => vi.mocked(h.animation.cancel).mock.calls.length === 0)).toBe(true);
    act(() => vi.advanceTimersByTime(150));
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(useAnimationStore.getState().queue).toEqual([]);
    act(() => commit());
    expect(handles.every(h => vi.mocked(h.animation.cancel).mock.calls.length === 0)).toBe(true);
    // Another Giant Growth on the same Bear: supplied 5/5 -> 8/8, not the earlier payload.
    const later = growth(70, 0, 8);
    act(() => enqueue(later));
    expect(handles).toHaveLength(6);
    expect(useAnimationStore.getState().activeStep?.effects[0].event).toEqual(later);
    expect(presented).toHaveBeenCalledTimes(3);
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(3);
    expect(handles.slice(0, 4).every(h => vi.mocked(h.animation.cancel).mock.calls.length === 0)).toBe(true);
    act(() => vi.advanceTimersByTime(150));
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(handles.every(h => vi.mocked(h.animation.cancel).mock.calls.length === 0)).toBe(true);
    act(() => usePreferencesStore.getState().setAnimationSpeedMultiplier(0));
    act(() => commit(1)); // Ephemerate below Growth returned Bear, without a new P/T event.
    expect(handles[0].animation.cancel).toHaveBeenCalledTimes(1);
    expect(handles[1].animation.cancel).toHaveBeenCalledTimes(1);
    expect(handles[2].animation.cancel).not.toHaveBeenCalled();
    expect(handles[3].animation.cancel).not.toHaveBeenCalled();
    expect(handles[4].animation.cancel).toHaveBeenCalledTimes(1);
    expect(handles[5].animation.cancel).toHaveBeenCalledTimes(1);
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(1);
    act(() => usePreferencesStore.getState().setAnimationSpeedMultiplier(1));
    act(() => enqueue(growth(70, 1)));
    expect(handles).toHaveLength(8);
  });

  it("hidden after natural drain cancels the live Growth tail without clearing unrelated owners", () => {
    board();
    act(() => enqueue(growth()));
    expect(handles).toHaveLength(2);
    act(() => vi.advanceTimersByTime(150));
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(useAnimationStore.getState().queue).toEqual([]);
    expect(document.querySelector("[data-pt-float]")?.textContent).toBe("+3/+3");
    expect(handles.every(h => vi.mocked(h.animation.cancel).mock.calls.length === 0)).toBe(true);
    act(() => {
      useAnimationStore.getState().veilFlight(99);
      useAnimationStore.getState().recordDisplayedLife([1], { total: 17 }, 0, 0, 1);
    });
    const idle = useAnimationStore.getState();
    const visibility = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    visibility.mockRestore();
    expect(handles[0].animation.cancel).toHaveBeenCalledTimes(1);
    expect(handles[1].animation.cancel).toHaveBeenCalledTimes(1);
    expect(document.querySelector("[data-pt-float]")).toBeNull();
    expect(useAnimationStore.getState().flightVeiledObjectIds).toBe(idle.flightVeiledObjectIds);
    expect(useAnimationStore.getState().displayedLife).toBe(idle.displayedLife);
    act(() => enqueue(growth()));
    expect(handles).toHaveLength(4);
    expect(document.querySelector("[data-pt-float]")?.textContent).toBe("+3/+3");
    expect(handles[2].animation.cancel).not.toHaveBeenCalled();
    expect(handles[3].animation.cancel).not.toHaveBeenCalled();
  });
  it.each(["clearActive", "clearDrained", "block", "all", "abandon", "undo", "takeback", "session", "hidden", "unmount"])(
    "explicit %s cancels live owned handles and new work gets a fresh lifetime", reason => {
      const view = board();
      act(() => enqueue(growth()));
      expect(handles).toHaveLength(2);
      if (reason === "clearDrained") act(() => vi.advanceTimersByTime(150));
      usePreventionCues.getState().show({
        target: { Player: 1 }, holdMs: PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE,
        at: { x: 0, y: 0 }, underBar: false, amount: 1, froms: [], size: 40, speed: 1,
      });
      act(() => {
        switch (reason) {
          case "clearActive": case "clearDrained": useAnimationStore.getState().clearQueue(); break;
          case "block": director.skip("block"); break;
          case "all": director.skip("all"); break;
          case "abandon": director.abandon(); break;
          case "undo": useGameStore.setState({ pendingUndoId: 9 }); break;
          case "takeback": useGameStore.setState(s => ({ rewindCount: s.rewindCount + 1 })); break;
          case "session": useGameStore.setState(s => ({ gameSessionGeneration: s.gameSessionGeneration + 1 })); break;
          case "hidden": {
            const visibility = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
            document.dispatchEvent(new Event("visibilitychange"));
            visibility.mockRestore();
            break;
          }
          case "unmount": view.unmount(); break;
        }
      });
      expect(handles[0].animation.cancel).toHaveBeenCalledTimes(1);
      expect(handles[1].animation.cancel).toHaveBeenCalledTimes(1);
      expect(document.querySelector("[data-pt-float]")).toBeNull();
      expect(usePreventionCues.getState().cues).toEqual([]);
      if (reason !== "unmount") {
        act(() => { useAnimationStore.getState().clearQueue(); enqueue(growth()); });
        expect(handles).toHaveLength(4);
      }
    },
  );
  it("keeps the original reduced-motion Bolt cue across an active quality change", () => {
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    motionPreferences.reduced = true;
    usePreferencesStore.setState({ vfxQuality: "reduced" });
    board();
    const hit = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    const bolt: GameEvent = { type: "DamageDealt", data: {
      source_id: 90, target: { Player: 1 }, amount: 3, is_combat: false,
    } };
    const delay = CARD_SLAM_FLIGHT_MS;
    act(() => enqueue(bolt));
    act(() => vi.advanceTimersByTime(50));
    act(() => usePreferencesStore.getState().setVfxQuality("full"));
    expect(hit.mock.calls.filter(([kind]) => kind === "DamageDealt")).toHaveLength(0);
    act(() => vi.advanceTimersByTime(delay - 50));
    expect(hit.mock.calls.filter(([kind]) => kind === "DamageDealt")).toHaveLength(1);
    expect(Array.from(document.querySelectorAll<HTMLElement>("[style]")).some(element =>
      element.style.background.includes("radial-gradient"))).toBe(true);
    act(() => vi.advanceTimersByTime(1000));
    expect(hit.mock.calls.filter(([kind]) => kind === "DamageDealt")).toHaveLength(1);
  });
  it.each(["reverseQuality", "reducedMotion", "pace"])("retains captured handles during active %s changes", change => {
    if (change === "reverseQuality") usePreferencesStore.setState({ vfxQuality: "minimal" });
    const view = board();
    act(() => enqueue(growth()));
    expect(handles).toHaveLength(2);
    const original = handles.slice();
    act(() => vi.advanceTimersByTime(50));
    act(() => {
      if (change === "reverseQuality") usePreferencesStore.getState().setVfxQuality("full");
      if (change === "pace") director.setPace(0.5);
      if (change === "reducedMotion") motionPreferences.reduced = true;
    });
    view.rerender(<><PermanentCard objectId={70} /><PermanentCard objectId={71} /><AnimationOverlay containerRef={containerRef} /></>);
    expect(handles).toEqual(original);
    expect(original.every(h => vi.mocked(h.animation.cancel).mock.calls.length === 0)).toBe(true);
    act(() => vi.advanceTimersByTime(100));
    expect(useAnimationStore.getState().activeStep).toBeNull();
    act(() => enqueue(growth()));
    expect(handles).toHaveLength(4);
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(2);
  });

  it("global speed zero starts no effect and does not cancel already running work", async () => {
    board();
    act(() => usePreferencesStore.getState().setAnimationSpeedMultiplier(0));
    await act(async () => { await director.play({
      steps: normalizeEvents([growth()]), snapshotSeq: 1, state: useGameStore.getState().gameState!,
    }); });
    expect(handles).toEqual([]);
    act(() => usePreferencesStore.getState().setAnimationSpeedMultiplier(1));
    act(() => enqueue(growth()));
    expect(handles).toHaveLength(2);
    act(() => usePreferencesStore.getState().setAnimationSpeedMultiplier(0));
    expect(handles.every(h => vi.mocked(h.animation.cancel).mock.calls.length === 0)).toBe(true);
  });
});
