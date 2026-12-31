import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { frameData, frameSteps, MotionGlobalConfig, visualElementStore } from "framer-motion";
import type * as Motion from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, GameObject, SubmitResult } from "../../../adapter/types.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import { preparePhasingCues, turnBannerPaint } from "../../../animation/phasingCues.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { processRemoteUpdate } from "../../../game/dispatch.ts";
import { DockedRailReserveContext } from "../../../hooks/useRailFootprintReserve.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { TurnBanner } from "../../animation/TurnBanner.tsx";
import { BattlefieldRow } from "../BattlefieldRow.tsx";
import { BattlefieldZoneOverflow } from "../BattlefieldZoneOverflow.tsx";
import { BoardInteractionContext } from "../BoardInteractionContext.tsx";
import { inspectTapEdgeRecordsForTests, PermanentCard } from "../PermanentCard.tsx";
import { PERMANENT_SPRING } from "../tapGeometry.ts";

interface MotionSpec {
  animate?: Record<string, unknown>;
  transition?: Record<string, unknown>;
}
const drawn = vi.hoisted(() => ({
  reduced: false, card: {} as MotionSpec, flash: {} as MotionSpec,
  turns: [] as { element: Element; rotate: unknown }[],
  turnTransition: {} as Motion.AnimationOptions,
  rotationStarts: [] as Element[],
  flashes: [] as Element[],
}));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof Motion>();
  // vi.mock runs before static React bindings have initialized.
  const React = await import("react");
  const observeBanner = vi.fn();
  const Div = React.forwardRef<HTMLDivElement, Record<string, unknown>>((props, ref) => {
    const element = React.useRef<HTMLDivElement>(null);
    React.useLayoutEffect(() => {
      if (props["data-permanent-card"] !== undefined) {
        element.current!.setAttribute("data-test-rotate", JSON.stringify((props.animate as MotionSpec["animate"])?.rotate));
      }
    });
    React.useLayoutEffect(() => {
      const node = element.current;
      if (!node || props["data-permanent-card"] === undefined) return;
      // Observe the very same value used by both animate(element) and animate={}.
      // No target/endpoint inference: even a cancelled competing spring counts.
      const rotate = actual.visualElementStore.get(node)!.getValue("rotate", 0);
      return rotate.on("animationStart", () => drawn.rotationStarts.push(node));
    }, [props]);
    React.useImperativeHandle(ref, () => element.current!, []);
    const isFlash = props["data-tap-flash"] !== undefined;
    React.useEffect(() => {
      const card = element.current?.closest("[data-permanent-card]");
      if (isFlash && card) drawn.flashes.push(card);
    }, [isFlash]);
    const spec = { animate: props.animate, transition: props.transition } as MotionSpec;
    if (props["data-permanent-card"] === 7) drawn.card = spec;
    if (props["data-tap-flash"] !== undefined) drawn.flash = spec;
    // Observe the banner on Motion's manual frame clock. Otherwise opacity
    // runs on happy-dom's separate Web Animations clock.
    return <actual.motion.div onUpdate={props["role"] === "status" ? observeBanner : undefined}
      {...props as Motion.HTMLMotionProps<"div">} ref={element}
      data-test-rotate={props["data-permanent-card"] === undefined ? undefined : JSON.stringify(spec.animate?.rotate)} />;
  });
  return {
    ...actual,
    animate: (element: Element, keyframes: Motion.DOMKeyframesDefinition, transition: Motion.AnimationOptions) => {
      drawn.turns.push({ element, rotate: keyframes.rotate });
      drawn.turnTransition = transition;
      element.setAttribute("data-test-rotate", JSON.stringify(keyframes.rotate));
      return actual.animate(element, keyframes, transition);
    },
    motion: new Proxy(actual.motion, {
      get: (target, property, receiver) => property === "div" ? Div : Reflect.get(target, property, receiver),
    }),
    useReducedMotion: () => drawn.reduced,
  };
});
vi.mock("../../card/CardImage.tsx", () => ({ CardImage: () => <div /> }));

// Island: "({T}: Add {U}.)". Only the engine-published tapped state changes.
function seed(tapped: boolean, incarnation = 1, grouped = false, events?: GameEvent[]) {
  const island = gameObjectFactory.land().onBattlefield().withId(7).named("Island")
    .params({ tapped, incarnation, card_types: { supertypes: ["Basic"], subtypes: ["Island"] } }).build();
  const objects = grouped ? [island, { ...island, id: 8, tapped: false }] : [island];
  publish(objects, events ?? [{ type: tapped ? "PermanentTapped" : "PermanentUntapped", data: { object_id: 7 } }]);
}

function publish(objects: GameObject[], events: GameEvent[]) {
  const gameState = buildGameState({ objects: buildObjectMap(...objects), battlefield: objects.map((obj) => obj.id) });
  useGameStore.getState().commitEngineSnapshot({
    state: gameState, legalResult: { actions: [], autoPassRecommended: false }, seq: nextSnapshotSeq(),
  }, { events });
}

function phaseOutIsland() {
  const island = useGameStore.getState().gameState!.objects[7];
  const state = gameStateFactory.withObjects({
    ...island, phase_status: { status: "PhasedOut", cause: "Directly" },
  }).build();
  const snapshot = { state, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() };
  const start = preparePhasingCues(snapshot, [{ type: "PermanentPhasedOut", data: { object_id: 7, indirect: false } }]);
  useGameStore.getState().commitEngineSnapshot(snapshot);
  start?.();
}

function GroupedLands() {
  const state = useGameStore((s) => s.gameState);
  return <BattlefieldRow groups={buildPlayerBattlefieldView(state, 0, false).lands} rowType="lands" />;
}

function seedCollapsedLands(tapped: boolean) {
  const island = useGameStore.getState().gameState!.objects[7];
  publish(Array.from({ length: 5 }, (_, index) => ({
    ...island, id: 7 + index, tapped: tapped && index === 4,
  })), tapped ? [{ type: "PermanentTapped", data: { object_id: 11 } }] : []);
}

function seedCreatures(tapped: boolean, events: GameEvent[]) {
  publish(Array.from({ length: 13 }, (_, index) =>
    gameObjectFactory.creature(2, 2).onBattlefield().withId(7 + index).named(`Creature ${index}`)
      .params({ tapped: tapped && index === 0, incarnation: 1 }).build(),
  ), events);
}

function CrowdedCreatures() {
  const state = useGameStore((s) => s.gameState);
  return <BattlefieldZoneOverflow
    groups={buildPlayerBattlefieldView(state, 0, false).creatures} zone="creatures" side="left"
  />;
}

// Independent first-peak calculation: the renderer must fit main's spring envelope.
function reservedOvershoot(angle: number): number {
  const { damping, stiffness, mass } = PERMANENT_SPRING;
  return angle * (1 + Math.exp(-Math.PI * damping / Math.sqrt(4 * stiffness * mass - damping ** 2)) - 1);
}

// Motion captures RAF at import time. Drive its real frame steps explicitly so
// both the tween's completion promise and React's later hand-off run in order.
async function advanceMotionTime(milliseconds: number) {
  await act(async () => {
    for (let elapsed = 0; elapsed < milliseconds; elapsed += 10) {
      const delta = Math.min(10, milliseconds - elapsed);
      await vi.advanceTimersByTimeAsync(delta);
      frameData.delta = delta;
      frameData.timestamp += delta;
      frameData.isProcessing = true;
      for (const step of Object.values(frameSteps)) step.process(frameData);
      frameData.isProcessing = false;
      await Promise.resolve();
    }
  });
}

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  vi.useFakeTimers();
  MotionGlobalConfig.useManualTiming = true;
  drawn.reduced = false;
  vi.stubGlobal("innerHeight", 600);
  drawn.card = {};
  drawn.flash = {};
  drawn.turns = [];
  drawn.turnTransition = {};
  drawn.rotationStarts = [];
  useGameStore.getState().reset();
  drawn.flashes = [];
  useAnimationStore.setState({ veiledObjectIds: new Set() });
  usePreferencesStore.setState({
    battlefieldCardDisplay: "full_card", tapRotation: "classic", animationSpeedMultiplier: 1,
    pacingMultipliers: { effects: 1, combat: 1, banners: 1 },
  });
  useUiStore.setState({
    selectedObjectId: null, hoveredObjectId: null, inspectedObjectId: null,
    combatMode: null, selectedAttackers: [], pendingAbilityChoice: null,
  });
  seed(false);
});
afterEach(() => {
  cleanup();
  cancelPresentationTails();
  useUiStore.getState().resetTurnBanner();
  useGameStore.getState().reset();
  useAnimationStore.setState({ veiledObjectIds: new Set() });
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  MotionGlobalConfig.useManualTiming = false;
  vi.useRealTimers();
});

describe("PermanentCard tap edges", () => {
  it("turns and flashes the untap immediately while the phase-in sweep is queued", async () => {
    const phased = gameObjectFactory.land().onBattlefield().withId(7).tapped()
      .params({ incarnation: 1, phase_status: { status: "PhasedOut", cause: "Directly" } }).build();
    publish([phased], []);
    const { container } = render(<PermanentCard objectId={7} />);
    const card = container.querySelector('[data-permanent-card="7"]');
    render(<TurnBanner />);
    const post = gameStateFactory.withObjects({
      ...phased, tapped: false, phase_status: { status: "PhasedIn" },
    }).build();
    act(() => useUiStore.setState({ showTurnBanner: true }));

    await act(async () => {
      const run = processRemoteUpdate({
        state: post, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
      }, [
        { type: "PermanentPhasedIn", data: { object_id: 7 } },
        { type: "PermanentUntapped", data: { object_id: 7 } },
      ]);
      await vi.advanceTimersByTimeAsync(200);
      await run;
    });
    expect(drawn.turns).toEqual([{ element: card, rotate: [null, -5, 0] }]);
    expect(card?.querySelector("[data-tap-flash]")).not.toBeNull();
    expect(card?.querySelector("[data-phasing-sweep]")).toBeNull();
    expect(card?.querySelector("[data-phased-out]")).not.toBeNull();
    expect(drawn.card.animate?.opacity).toBe(0.7);
  });

  it("starts the phase-out sweep when the banner root fades, before it unmounts", async () => {
    const island = useGameStore.getState().gameState!.objects[7];
    const { container } = render(<PermanentCard objectId={7} />);
    const opacity = drawn.card.animate?.opacity;
    render(<TurnBanner />);
    act(() => useUiStore.setState({ showTurnBanner: true }));
    const banner = screen.getByRole("status");
    await advanceMotionTime(350);
    expect(banner.style.opacity).toBe("1");
    await act(async () => {
      const run = processRemoteUpdate({
        state: gameStateFactory.withObjects({
          ...island, phase_status: { status: "PhasedOut", cause: "Directly" },
        }).build(),
        legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
      }, [{ type: "PermanentPhasedOut", data: { object_id: 7, indirect: false } }]);
      await vi.advanceTimersByTimeAsync(200);
      await run;
    });
    expect(opacity).toBe(1);
    expect(drawn.card.animate?.opacity).toBe(opacity);
    expect(container.querySelector("[data-phasing-sweep]")).toBeNull();

    act(() => {
      useUiStore.setState({ showTurnBanner: false });
      // React has not committed the exit yet, even though the old fade clock
      // would have elapsed.
      vi.advanceTimersByTime(500);
    });
    expect(drawn.card.animate?.opacity).toBe(opacity);
    for (let elapsed = 0; elapsed < 500 && banner.style.opacity !== "0"; elapsed += 10) {
      expect(container.querySelector("[data-phasing-sweep]")).toBeNull();
      await advanceMotionTime(10);
    }
    expect(banner.style.opacity).toBe("0");
    expect(banner).toBeInTheDocument();
    expect(container.querySelector("[data-phasing-sweep='out']")).not.toBeNull();
    expect(drawn.card.animate?.opacity).toBe(0.7);
  });

  it("sweeps the individual drawer card but not its folded row stand-in", () => {
    phaseOutIsland();
    const { container, rerender } = render(<PermanentCard objectId={7} countBadge={{ kind: "row-total", value: 5 }} />);
    expect(container.querySelector("[data-phasing-sweep]")).toBeNull();
    rerender(<PermanentCard objectId={7} />);
    expect(container.querySelector("[data-phasing-sweep='out']")).not.toBeNull();
  });

  it.each([[0.5, 275], [2, 1100]])("paces the sweep and its CSS clock at %sx Effects", (effects, duration) => {
    usePreferencesStore.getState().setPacingMultiplier("effects", effects);
    phaseOutIsland();
    vi.advanceTimersByTime(100);
    const { container } = render(<PermanentCard objectId={7} />);
    const sweep = container.querySelector("[data-phasing-sweep='out']");
    expect(sweep).toHaveStyle({ animationDuration: `${duration}ms`, animationDelay: "-100ms" });
    act(() => vi.advanceTimersByTime(duration - 101));
    expect(sweep).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1));
    expect(container.querySelector("[data-phasing-sweep]")).toBeNull();
  });

  it("keeps a merged Island pile at rest while its representative phases in", async () => {
    seedCollapsedLands(false);
    const merged = useGameStore.getState().gameState!;
    publish(merged.battlefield.map((id): GameObject => id === 7
      ? { ...merged.objects[id], phase_status: { status: "PhasedOut", cause: "Directly" } }
      : merged.objects[id]), []);
    const { container } = render(<GroupedLands />);
    expect(container.querySelector('[data-permanent-card="7"] [data-phased-out]')).not.toBeNull();
    turnBannerPaint.setState(true, true);
    try {
      await act(async () => {
        const run = processRemoteUpdate({
          state: merged, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
        }, [{ type: "PermanentPhasedIn", data: { object_id: 7 } }]);
        await vi.advanceTimersByTimeAsync(200);
        await run;
      });

      const pile = container.querySelector('[data-permanent-card="7"][data-grouped-ids="7 8 9 10 11"]')!;
      expect(pile).not.toBeNull();
      expect(drawn.card.animate?.opacity).toBe(1);
      expect(pile.querySelector("[data-phased-out], [data-phasing-waiting]")).toBeNull();
      act(() => turnBannerPaint.setState(false, true));
      expect(pile.querySelector("[data-phasing-sweep]")).toBeNull();
    } finally {
      act(() => turnBannerPaint.setState(false, true));
    }
  });

  it("keeps the queued look and sweep on a land remounted by a phase-out split", async () => {
    seed(false, 1, true, []);
    const before = useGameStore.getState().gameState!;
    const { container } = render(<GroupedLands />);
    const selector = '[data-permanent-card="8"]';
    const original = container.querySelector(selector);
    expect(original).not.toBeNull();
    turnBannerPaint.setState(true, true);
    try {
      await act(async () => {
        const run = processRemoteUpdate({
          state: { ...before, objects: { ...before.objects, 8: {
            ...before.objects[8], phase_status: { status: "PhasedOut", cause: "Directly" },
          } } },
          legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
        }, [{ type: "PermanentPhasedOut", data: { object_id: 8, indirect: false } }]);
        await vi.advanceTimersByTimeAsync(200);
        await run;
      });

      const remounted = container.querySelector(selector)!;
      expect(remounted).not.toBe(original);
      expect(remounted.querySelector("[data-phasing-waiting='out']")).not.toBeNull();
      expect(remounted.querySelector("[data-phased-out], [data-phasing-sweep]")).toBeNull();

      act(() => turnBannerPaint.setState(false, true));
      expect(remounted.querySelector("[data-phasing-sweep='out']")).not.toBeNull();
    } finally {
      act(() => turnBannerPaint.setState(false, true));
    }
  });

  it("sweeps a visible attachment peek that phases out indirectly", async () => {
    const host = gameObjectFactory.land().onBattlefield().withId(7).params({ attachments: [8, 9] }).build();
    const attachment = (id: number) => gameObjectFactory.enchantment().onBattlefield().withId(id).named("Wild Growth")
      .params({ card_types: { subtypes: ["Aura"] }, attached_to: { type: "Object", data: 7 } }).build();
    const objects = [host, attachment(8), attachment(9)];
    publish(objects, []);
    const { container } = render(<PermanentCard objectId={7} />);

    await act(async () => {
      const post = gameStateFactory.withObjects(...objects.map((object): GameObject => ({
        ...object, phase_status: { status: "PhasedOut", cause: object.id === 7 ? "Directly" : "Indirectly" },
      }))).build();
      const run = processRemoteUpdate({
        state: post, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
      }, objects.map(({ id }) => ({ type: "PermanentPhasedOut", data: { object_id: id, indirect: id !== 7 } })));
      await vi.advanceTimersByTimeAsync(3 * 200);
      await run;
    });
    const owners = Array.from(container.querySelectorAll("[data-phasing-sweep='out']"), (sweep) =>
      sweep.closest("[data-permanent-card]")?.getAttribute("data-permanent-card"));
    expect(owners.sort()).toEqual(["7", "8"]);
  });

  it.each(["classic", "mtga"] as const)("turns and flashes on tap and untap without changing the %s resting angle", async (tapRotation) => {
    usePreferencesStore.setState({ tapRotation });
    const angle = tapRotation === "classic" ? 90 : 8;
    const overshoot = Math.min(5, reservedOvershoot(angle));
    const { container } = render(<PermanentCard objectId={7} />);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();

    act(() => seed(true));
    expect(drawn.turns.at(-1)?.rotate).toEqual([null, angle + overshoot, angle]);
    expect(drawn.card.animate?.rotate).toBe(0);
    expect(drawn.card.transition?.rotate).toEqual(PERMANENT_SPRING);
    expect(drawn.turnTransition).toMatchObject({ duration: 0.22, times: [0, 0.7, 1] });
    expect(container.querySelector("[data-tap-flash]")).not.toBeNull();
    expect(drawn.flash.transition).toMatchObject({ duration: 0.3 });
    expect(drawn.flash.animate).toEqual({ opacity: 0 });

    await advanceMotionTime(300);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    expect(drawn.card.animate?.rotate).toBe(angle);
    act(() => seed(false));
    expect(drawn.turns.at(-1)?.rotate).toEqual([null, -overshoot, 0]);
    expect(container.querySelector("[data-tap-flash]")).not.toBeNull();
  });

  it("keeps a tap edge when two identical lands split through the production grouped row", () => {
    seed(false, 1, true);
    const { container } = render(<GroupedLands />);
    const original = container.querySelector('[data-permanent-card="7"]');
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(2);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();

    act(() => seed(true, 1, true));
    const tappedCard = container.querySelector('[data-permanent-card="7"]');
    expect(tappedCard).not.toBe(original);
    expect(tappedCard?.querySelector("[data-tap-flash]")).not.toBeNull();
    expect(drawn.turns.at(-1)?.rotate).toEqual([0, 95, 90]);
    expect(container.querySelector('[data-permanent-card="8"] [data-tap-flash]')).toBeNull();
  });

  it("turns and flashes a previously unmounted member split from five collapsed lands", () => {
    seedCollapsedLands(false);
    const { container } = render(<GroupedLands />);
    expect(container.querySelectorAll("[data-permanent-card]").length).toBe(1);
    expect(container.querySelector('[data-permanent-card="11"]')).toBeNull();

    act(() => seedCollapsedLands(true));
    const singleton = container.querySelector('[data-permanent-card="11"]');
    expect(singleton?.getAttribute("data-test-rotate")).toBe(JSON.stringify([0, 95, 90]));
    expect(singleton?.querySelector("[data-tap-flash]")).not.toBeNull();
    expect(container.querySelector('[data-permanent-card="7"] [data-tap-flash]')).toBeNull();
  });

  it("keeps both tap publications made before a single grouped-row commit", () => {
    seed(false, 1, true);
    const { container } = render(<GroupedLands />);

    act(() => {
      seed(true, 1, true);
      const objects = Object.values(useGameStore.getState().gameState!.objects)
        .map((obj) => obj.id === 8 ? { ...obj, tapped: true } : obj);
      publish(objects, [{ type: "PermanentTapped", data: { object_id: 8 } }]);
    });

    for (const id of [7, 8]) {
      const card = container.querySelector(`[data-permanent-card="${id}"]`);
      expect(card).not.toBeNull();
      expect(card?.getAttribute("data-test-rotate")).toBe(JSON.stringify([null, 95, 90]));
      expect(card?.querySelector("[data-tap-flash]")).not.toBeNull();
    }
  });

  it.each([false, true])("animates a fresh member merging into a tapped=%s collapsed pile once", async (tapped) => {
    seedCollapsedLands(false);
    const objects = Object.values(useGameStore.getState().gameState!.objects)
      .map((obj) => ({ ...obj, tapped: obj.id === 11 ? !tapped : tapped }));
    publish(objects, []);
    const { container } = render(<GroupedLands />);
    expect(container.querySelectorAll("[data-permanent-card]").length).toBe(5);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();

    act(() => publish(objects.map((obj) => ({ ...obj, tapped })), [{
      type: tapped ? "PermanentTapped" : "PermanentUntapped", data: { object_id: 11 },
    }]));

    const representative = container.querySelector('[data-permanent-card="7"]');
    expect(container.querySelectorAll("[data-permanent-card]").length).toBe(1);
    expect(container.querySelector('[data-permanent-card="11"]')).toBeNull();
    expect(representative?.getAttribute("data-test-rotate")).toBe(JSON.stringify(tapped ? [0, 95, 90] : [90, -5, 0]));
    expect(representative?.querySelector("[data-tap-flash]")).not.toBeNull();
    await advanceMotionTime(300);
    expect(representative?.querySelector("[data-tap-flash]")).toBeNull();
    act(() => publish(objects.map((obj) => ({ ...obj, tapped })), []));
    expect(representative?.getAttribute("data-test-rotate")).toBe(tapped ? "90" : "0");
    expect(representative?.querySelector("[data-tap-flash]")).toBeNull();
  });

  it.each([false, true])("restarts each same-direction merge into an already tapped=%s collapsed pile", (tapped) => {
    const island = useGameStore.getState().gameState!.objects[7];
    let objects = Array.from({ length: 7 }, (_, index) => ({
      ...island, id: 7 + index, tapped: index < 5 ? tapped : !tapped,
    }));
    publish(objects, []);
    const { container } = render(<GroupedLands />);
    const representative = container.querySelector('[data-permanent-card="7"]');
    expect(representative).not.toBeNull();
    expect(representative?.getAttribute("data-grouped-ids")).toBe("7 8 9 10 11");
    let previousFlash: Element | null = null;

    for (const id of [12, 13]) {
      const turnsBefore = drawn.turns.length;
      objects = objects.map((obj) => obj.id === id ? { ...obj, tapped } : obj);
      act(() => publish(objects, [{
        type: tapped ? "PermanentTapped" : "PermanentUntapped", data: { object_id: id },
      }]));

      expect(container.querySelector('[data-permanent-card="7"]')).toBe(representative);
      const flash = representative?.querySelector("[data-tap-flash]") ?? null;
      expect(flash).not.toBeNull();
      expect(flash).not.toBe(previousFlash);
      expect(drawn.turns.length).toBe(turnsBefore + 1);
      expect(drawn.turns.at(-1)).toEqual({
        element: representative, rotate: tapped ? [0, 95, 90] : [90, -5, 0],
      });
      previousFlash = flash;
      act(() => vi.advanceTimersByTime(100));
    }

    act(() => vi.advanceTimersByTime(199));
    expect(representative?.querySelector("[data-tap-flash]")).toBe(previousFlash);
    act(() => vi.advanceTimersByTime(1));
    expect(representative?.querySelector("[data-tap-flash]")).toBeNull();
  });

  it.each([1000, 1001])("consumes a hidden member's pending edge only while fresh, age=%s ms", (age) => {
    const island = useGameStore.getState().gameState!.objects[7];
    const pile = Array.from({ length: 5 }, (_, index) => ({ ...island, id: 7 + index, tapped: true }));
    const member = { ...island, id: 12, controller: 1 as const, tapped: false };
    publish([...pile, member], []);
    const { container } = render(<GroupedLands />);
    const representative = container.querySelector('[data-permanent-card="7"]');
    const memberSurface = render(<PermanentCard objectId={12} />);
    memberSurface.unmount();

    act(() => publish([...pile, { ...member, tapped: true }], [{
      type: "PermanentTapped", data: { object_id: 12 },
    }]));
    expect(container.querySelector('[data-permanent-card="12"]')).toBeNull();
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    act(() => vi.advanceTimersByTime(age));
    act(() => publish([...pile, { ...member, tapped: true, controller: 0 }], []));

    expect(container.querySelector('[data-permanent-card="7"]')).toBe(representative);
    expect(representative?.getAttribute("data-grouped-ids")).toBe("7 8 9 10 11 12");
    expect(representative?.querySelector("[data-tap-flash]") !== null).toBe(age <= 1000);
    expect(representative?.getAttribute("data-test-rotate")).toBe(age <= 1000 ? JSON.stringify([0, 95, 90]) : "90");
  });

  it.each([100, 101])("replays a tap for a card that remounts only within the 100 ms window, age=%s ms", (age) => {
    const island = useGameStore.getState().gameState!.objects[7];
    const card = { ...island, id: 12, tapped: false };
    publish([card], []);
    // The card paints once (so its last seen state is known) and leaves the board view.
    render(<PermanentCard objectId={12} />).unmount();

    act(() => publish([{ ...card, tapped: true }], [{ type: "PermanentTapped", data: { object_id: 12 } }]));
    act(() => vi.advanceTimersByTime(age));
    const { container } = render(<PermanentCard objectId={12} />);

    // A fresh mount takes the short window, not the 1,000 ms one a mounted card gets.
    // The card itself is still on screen when the window has passed, so an empty
    // container cannot satisfy the "no replay" side.
    expect(container.querySelector('[data-permanent-card="12"]')).not.toBeNull();
    expect(container.querySelector("[data-tap-flash]") !== null).toBe(age <= 100);
    expect(drawn.turns.length > 0).toBe(age <= 100);
  });

  it("does not animate a tap and untap before a single React commit", () => {
    const { container } = render(<GroupedLands />);
    act(() => {
      seed(true);
      seed(false);
    });
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    expect(drawn.card.animate?.rotate).toBe(0);
    expect(drawn.turns).toEqual([]);
  });

  it.each([false, true])("does not animate an eventless member merge into a tapped=%s pile", (tapped) => {
    seedCollapsedLands(false);
    const objects = Object.values(useGameStore.getState().gameState!.objects)
      .map((obj) => ({ ...obj, tapped: obj.id === 11 ? !tapped : tapped }));
    publish(objects, []);
    const { container } = render(<GroupedLands />);

    act(() => publish(objects.map((obj) => ({ ...obj, tapped })), []));
    expect(container.querySelectorAll("[data-permanent-card]").length).toBe(1);
    expect(container.querySelector('[data-permanent-card="7"]')?.getAttribute("data-test-rotate")).toBe(tapped ? "90" : "0");
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
  });

  it("prunes both tap ledgers when a token leaves the game", () => {
    const token = { ...useGameStore.getState().gameState!.objects[7], is_token: true };
    publish([token], []);
    const { container } = render(<GroupedLands />);
    act(() => publish([{ ...token, tapped: true }], [{ type: "PermanentTapped", data: { object_id: 7 } }]));
    expect(inspectTapEdgeRecordsForTests(7)).toEqual({ seen: true, published: true });

    act(() => publish([], []));
    expect(container.querySelector("[data-permanent-card]")).toBeNull();
    expect(inspectTapEdgeRecordsForTests(7)).toEqual({ seen: false, published: false });
  });

  it.each([
    { restore: false, retainedEvents: false },
    { restore: false, retainedEvents: true },
    { restore: true, retainedEvents: false },
    { restore: true, retainedEvents: true },
  ])("fences only reverted pending edges: restore=$restore retainedEvents=$retainedEvents", ({ restore, retainedEvents }) => {
    seed(false, 1, true);
    const { container } = render(<GroupedLands />);

    act(() => {
      seed(true, 1, true);
      const gameState = useGameStore.getState().gameState!;
      useGameStore.setState({
        gameState: {
          ...gameState,
          objects: { ...gameState.objects, 7: { ...gameState.objects[7], tapped: !restore } },
        },
        ...(retainedEvents ? {} : { events: [] }),
      });
      expect(inspectTapEdgeRecordsForTests(7).published).toBe(!restore);
    });

    const card = container.querySelector('[data-permanent-card="7"]');
    expect(card).not.toBeNull();
    expect(card?.getAttribute("data-test-rotate")).toBe(restore ? "0" : JSON.stringify([0, 95, 90]));
    expect(card?.querySelector("[data-tap-flash]") !== null).toBe(!restore);
  });

  it("activates Llanowar Elves through the foreground drawer with exactly one turn and flash per surface", async () => {
    seedCreatures(false, []);
    const activation: GameAction = { type: "ActivateAbility", data: { source_id: 7, ability_index: 0 } };
    const elves = gameObjectFactory.creature(1, 1).onBattlefield().withId(7).named("Llanowar Elves")
      .params({
        tapped: false, incarnation: 1, has_summoning_sickness: false, entered_battlefield_turn: 1,
        abilities: [{
          kind: "Activated", is_mana_ability: true, cost: { type: "Tap" },
          description: "{T}: Add {G}.",
          effect: { type: "Mana", produced: { type: "Fixed", colors: ["Green"] } },
        }],
      }).build();
    const state = {
      ...useGameStore.getState().gameState!, turn_number: 2,
      objects: { ...useGameStore.getState().gameState!.objects, 7: elves },
    };
    const after = { ...state, objects: { ...state.objects, 7: { ...elves, tapped: true } } };
    const tap: GameEvent = { type: "PermanentTapped", data: { object_id: 7 } };
    const adapter = buildEngineAdapterMock(after, {
      submitAction: vi.fn().mockResolvedValue({ events: [tap], log_entries: [] } satisfies SubmitResult),
      getSnapshot: vi.fn(async () => ({
        state: after, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
      })),
    });
    useGameStore.setState({ adapter, gameMode: "ai" });
    useGameStore.getState().commitEngineSnapshot({
      state, seq: nextSnapshotSeq(),
      legalResult: buildLegalActionsResult({
        actions: [activation], legalActionsByObject: { 7: [activation] },
      }),
    }, { events: [] });
    const { container } = render(
      <BoardInteractionContext.Provider value={{
        activatableObjectIds: new Set(), manaTappableObjectIds: new Set([7]),
        blockableAttackerIds: new Set(), boardChoiceObjectIds: new Set(),
        committedAttackerIds: new Set(), committedBlockerIds: new Set(), incomingAttackerCounts: new Map(),
        selectableSacrificeObjectIds: new Set(), selectableManaCostCreatureIds: new Set(),
        showActivationRings: true, undoableTapObjectIds: new Set(),
        validAttackerIds: new Set(), validTargetObjectIds: new Set(),
      }}>
        <CrowdedCreatures />
      </BoardInteractionContext.Provider>,
    );
    fireEvent.click(screen.getByRole("button", { name: /open creatures drawer/i }));
    const drawer = screen.getByRole("dialog");
    const foreground = drawer.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    const overview = container.querySelector('[data-permanent-card="7"]')!;
    expect(document.querySelectorAll('[data-permanent-card="7"]').length).to.equal(2);
    await advanceMotionTime(20);
    expect(drawn.rotationStarts).toEqual([]);
    expect(drawn.flashes.length).to.equal(0);

    await act(async () => {
      fireEvent.click(foreground);
      await vi.advanceTimersByTimeAsync(0);
    });

    expect(adapter.submitAction.mock.calls.length).to.equal(1);
    expect(adapter.submitAction.mock.calls[0]).to.deep.equal([activation, 0]);
    for (const card of [foreground, overview]) {
      expect(visualElementStore.get(card)!.getValue("rotate")!.isAnimating()).toBe(true);
      expect(card.querySelectorAll("[data-tap-flash]").length).to.equal(1);
      expect(drawn.rotationStarts.filter((element) => element === card)).toEqual([card]);
      expect(drawn.flashes.filter((element) => element === card).length).to.equal(1);
    }
    await advanceMotionTime(250);
    for (const card of [foreground, overview]) {
      const rotate = visualElementStore.get(card)!.getValue("rotate")!;
      expect(rotate.get()).toBe(90);
      expect(rotate.isAnimating()).toBe(false);
      expect(drawn.rotationStarts.filter((element) => element === card)).toEqual([card]);
    }
    await advanceMotionTime(750);
    for (const card of [foreground, overview]) {
      expect(card.querySelector("[data-tap-flash]")).to.equal(null);
      expect(visualElementStore.get(card)!.getValue("rotate")!.get()).toBe(90);
      expect((card as HTMLElement).style.transform).toContain("rotate(90deg)");
      // Count through completion, the flash timeout, and declarative hand-off.
      expect(drawn.rotationStarts.filter((element) => element === card)).toEqual([card]);
      expect(drawn.flashes.filter((element) => element === card).length).to.equal(1);
    }
  });

  it.each([
    { initiallyTapped: false, elapsed: 100 },
    { initiallyTapped: true, elapsed: 100 },
    { initiallyTapped: false, elapsed: 250 },
    { initiallyTapped: true, elapsed: 250 },
  ])("settles an eventless reversal after $elapsed ms, initiallyTapped=$initiallyTapped", async ({ initiallyTapped, elapsed }) => {
    seed(initiallyTapped);
    const { container } = render(<PermanentCard objectId={7} />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    await advanceMotionTime(1000);
    drawn.rotationStarts = [];
    act(() => seed(!initiallyTapped));
    await advanceMotionTime(elapsed);

    act(() => seed(initiallyTapped, 1, false, []));
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
    await advanceMotionTime(1000);

    const rotate = visualElementStore.get(card)!.getValue("rotate")!;
    expect(rotate.get()).toBe(initiallyTapped ? 90 : 0);
    expect(rotate.isAnimating()).toBe(false);
    expect(card.style.transform).toBe(initiallyTapped ? "rotate(90deg)" : "none");
    expect(drawn.rotationStarts).toEqual([card, card]);
  });

  it("snaps an eventless quarter turn before a docked host's open fan gives up its side room", async () => {
    const publishHost = (tapped: boolean) => publish([
      gameObjectFactory.creature(2, 2).onBattlefield().withId(7).named("Grizzly Bears")
        .params({ tapped, incarnation: 1, attachments: [8, 9] }).build(),
      ...[8, 9].map((id) => gameObjectFactory.land().onBattlefield().withId(id).named("Short Sword").params({
        attached_to: { type: "Object", data: 7 },
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      }).build()),
    ], []);
    publishHost(false);
    useUiStore.setState({ selectedObjectId: 7 });
    const { container } = render(
      <DockedRailReserveContext.Provider value={true}><PermanentCard objectId={7} /></DockedRailReserveContext.Provider>,
    );
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    await advanceMotionTime(1000);
    expect(card.hasAttribute("data-fan-reserve")).toBe(true);

    act(() => publishHost(true));
    await advanceMotionTime(20);
    expect(card.hasAttribute("data-fan-down")).toBe(true);
    expect(visualElementStore.get(card)!.getValue("rotate")!.get()).toBe(90);
  });

  it("settles two consecutive mid-turn eventless reversals on the same card", async () => {
    const { container } = render(<PermanentCard objectId={7} />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    const rotate = visualElementStore.get(card)!.getValue("rotate")!;
    await advanceMotionTime(20);

    for (let reversal = 1; reversal <= 2; reversal++) {
      act(() => seed(true));
      await advanceMotionTime(100);
      expect(rotate.get()).toBeGreaterThan(0);
      expect(rotate.get()).toBeLessThan(90);
      expect(drawn.rotationStarts).toHaveLength(2 * reversal - 1);

      act(() => seed(false, 1, false, []));
      await advanceMotionTime(1000);
      expect(container.querySelector('[data-permanent-card="7"]')).toBe(card);
      expect(rotate.get(), `reversal ${reversal}`).toBe(0);
      expect(rotate.isAnimating()).toBe(false);
      expect(card.style.transform).toBe("none");
      expect(card.querySelector("[data-tap-flash]")).toBeNull();
      expect(drawn.rotationStarts).toEqual(Array(2 * reversal).fill(card));
    }
  });

  it("keeps one turn and flash across the compact-height breakpoint mid-edge", async () => {
    const island = useGameStore.getState().gameState!.objects[7];
    const objects = Array.from({ length: 6 }, (_, index) => ({
      ...island, id: 7 + index, tapped: index < 5,
    }));
    publish(objects, []);
    const { container } = render(<GroupedLands />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    await advanceMotionTime(1000);
    drawn.rotationStarts = [];
    act(() => publish(objects.map((obj) => ({ ...obj, tapped: true })), [{
      type: "PermanentTapped", data: { object_id: 12 },
    }]));
    expect(drawn.turns.at(-1)).toEqual({ element: card, rotate: [0, 95, 90] });
    const rotate = visualElementStore.get(card)!.getValue("rotate")!;
    await advanceMotionTime(100);
    expect(rotate.get()).toBeGreaterThan(12);
    expect(rotate.get()).toBeLessThan(90);
    expect(drawn.rotationStarts).toEqual([card]);
    const flash = card.querySelector("[data-tap-flash]");
    expect(flash).not.toBeNull();

    act(() => {
      vi.stubGlobal("innerHeight", 499);
      window.dispatchEvent(new Event("resize"));
    });
    expect(container.querySelector('[data-permanent-card="7"]')).toBe(card);
    expect(card.querySelector("[data-tap-flash]")).toBe(flash);
    expect(drawn.rotationStarts).toEqual([card]);
    await advanceMotionTime(1000);

    expect(rotate.get()).toBe(12);
    expect(rotate.isAnimating()).toBe(false);
    expect(card.style.transform).toBe("rotate(12deg)");
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
    expect(drawn.rotationStarts).toEqual([card]);
    expect(drawn.flashes).toEqual([card]);
  });

  it("spends the flash on hide after a breakpoint change has settled the turn", async () => {
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const island = useGameStore.getState().gameState!.objects[7];
    const objects = Array.from({ length: 6 }, (_, index) => ({
      ...island, id: 7 + index, tapped: index < 5,
    }));
    publish(objects, []);
    const { container } = render(<GroupedLands />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    await advanceMotionTime(1000);
    act(() => publish(objects.map((obj) => ({ ...obj, tapped: true })), [{
      type: "PermanentTapped", data: { object_id: 12 },
    }]));
    expect(card.querySelector("[data-tap-flash]")).not.toBeNull();
    act(() => {
      vi.stubGlobal("innerHeight", 499);
      window.dispatchEvent(new Event("resize"));
    });
    expect(card.querySelector("[data-tap-flash]")).not.toBeNull();

    act(() => {
      visibility.mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
    });
    act(() => {
      visibility.mockReturnValue("visible");
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
  });

  it("discards a turn hidden before its first frame instead of replaying it on resume", async () => {
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const { container } = render(<PermanentCard objectId={7} />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    const rotate = visualElementStore.get(card)!.getValue("rotate")!;
    await advanceMotionTime(20);
    act(() => seed(true));
    expect(rotate.get()).toBe(0);
    expect(rotate.isAnimating()).toBe(true);
    expect(drawn.rotationStarts).toEqual([card]);
    expect(card.querySelector("[data-tap-flash]")).not.toBeNull();

    act(() => {
      visibility.mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
    });
    // Resume well inside the flash's own 300 ms, so only the hide can end it.
    await act(async () => { await vi.advanceTimersByTimeAsync(50); });
    act(() => {
      visibility.mockReturnValue("visible");
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
    expect(rotate.get()).toBe(90);
    expect(rotate.isAnimating()).toBe(false);
    for (const elapsed of [10, 160, 1000]) {
      await advanceMotionTime(elapsed);
      expect(rotate.get()).toBe(90);
      expect(rotate.isAnimating()).toBe(false);
      expect(card.style.transform).toBe("rotate(90deg)");
    }
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
    expect(drawn.rotationStarts).toEqual([card]);
    expect(drawn.flashes).toEqual([card]);
  });

  it.each([false, true])("finishes exactly one turn at fastest positive pacing before any frame, initiallyTapped=%s", async (initiallyTapped) => {
    seed(initiallyTapped);
    usePreferencesStore.setState({
      animationSpeedMultiplier: 0.05, pacingMultipliers: { effects: 0.05, combat: 1, banners: 1 },
    });
    const { container } = render(<PermanentCard objectId={7} />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    await advanceMotionTime(1000);
    drawn.rotationStarts = [];
    act(() => seed(!initiallyTapped));
    expect(drawn.rotationStarts).toEqual([card]);

    // Expire the 0.75 ms flash without letting Motion process its first frame.
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
    expect(visualElementStore.get(card)!.getValue("rotate")!.isAnimating()).toBe(true);
    await advanceMotionTime(1000);

    expect(visualElementStore.get(card)!.getValue("rotate")!.get()).toBe(initiallyTapped ? 0 : 90);
    expect(card.style.transform).toBe(initiallyTapped ? "none" : "rotate(90deg)");
    expect(drawn.rotationStarts).toEqual([card]);
  });

  it.each([false, true])("keeps one turn when only effects pacing changes mid-edge, initiallyTapped=%s", async (initiallyTapped) => {
    seed(initiallyTapped);
    const { container } = render(<PermanentCard objectId={7} />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    await advanceMotionTime(1000);
    drawn.rotationStarts = [];
    act(() => seed(!initiallyTapped));
    await advanceMotionTime(100);
    const rotate = visualElementStore.get(card)!.getValue("rotate")!;
    expect(rotate.isAnimating()).toBe(true);

    act(() => usePreferencesStore.setState({
      pacingMultipliers: { effects: 2, combat: 1, banners: 1 },
    }));
    expect(drawn.rotationStarts).toEqual([card]);
    // The turn still ends at its original 220 ms deadline, not a stretched 440 ms.
    await advanceMotionTime(130);
    expect(rotate.get()).toBe(initiallyTapped ? 0 : 90);
    expect(rotate.isAnimating()).toBe(false);
    await advanceMotionTime(2000);

    expect(rotate.get()).toBe(initiallyTapped ? 0 : 90);
    expect(rotate.isAnimating()).toBe(false);
    expect(card.style.transform).toBe(initiallyTapped ? "none" : "rotate(90deg)");
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
    expect(drawn.rotationStarts).toEqual([card]);
  });

  it.each([
    { effects: 0.2, label: "faster" },
    { effects: 3, label: "slower" },
  ])("keeps the flash for its original 300 ms when effects pacing turns $label mid-flash", async ({ effects }) => {
    seed(false);
    const { container } = render(<PermanentCard objectId={7} />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    await advanceMotionTime(1000);
    act(() => seed(true));
    await advanceMotionTime(100);
    expect(card.querySelector("[data-tap-flash]")).not.toBeNull();

    act(() => usePreferencesStore.setState({
      pacingMultipliers: { effects, combat: 1, banners: 1 },
    }));
    await advanceMotionTime(190);
    expect(card.querySelector("[data-tap-flash]")).not.toBeNull();
    await advanceMotionTime(10);
    expect(card.querySelector("[data-tap-flash]")).toBeNull();

    // The next edge takes the new pace.
    await advanceMotionTime(5000);
    act(() => seed(false));
    await advanceMotionTime(300 * effects - 1);
    expect(card.querySelector("[data-tap-flash]")).not.toBeNull();
    await advanceMotionTime(1);
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
  });

  it.each([false, true])("supersedes a moving edge with a published opposite edge at fastest pacing, initiallyTapped=%s", async (initiallyTapped) => {
    seed(initiallyTapped);
    const { container } = render(<PermanentCard objectId={7} />);
    const card = container.querySelector<HTMLElement>('[data-permanent-card="7"]')!;
    await advanceMotionTime(1000);
    drawn.rotationStarts = [];
    act(() => seed(!initiallyTapped));
    await advanceMotionTime(100);
    const rotate = visualElementStore.get(card)!.getValue("rotate")!;
    expect(rotate.get()).not.toBe(initiallyTapped ? 0 : 90);

    act(() => {
      usePreferencesStore.setState({
        animationSpeedMultiplier: 0.05, pacingMultipliers: { effects: 0.05, combat: 1, banners: 1 },
      });
      seed(initiallyTapped);
    });
    expect(drawn.rotationStarts).toEqual([card, card]);
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(card.querySelector("[data-tap-flash]")).toBeNull();
    expect(rotate.isAnimating()).toBe(true);
    await advanceMotionTime(1000);

    expect(rotate.get()).toBe(initiallyTapped ? 90 : 0);
    expect(rotate.isAnimating()).toBe(false);
    expect(card.style.transform).toBe(initiallyTapped ? "rotate(90deg)" : "none");
    expect(drawn.rotationStarts).toEqual([card, card]);
  });

  it("does not replay a stale tap when the crowded creature drawer opens later", () => {
    seedCreatures(false, []);
    const { container } = render(<CrowdedCreatures />);
    act(() => seedCreatures(true, [{ type: "PermanentTapped", data: { object_id: 7 } }]));
    expect(container.querySelector('[data-permanent-card="7"] [data-tap-flash]')).not.toBeNull();
    act(() => vi.advanceTimersByTime(5_000));
    fireEvent.click(screen.getByRole("button", { name: /open creatures drawer/i }));

    const card = screen.getByRole("dialog").querySelector('[data-permanent-card="7"]');
    expect(card?.getAttribute("data-test-rotate")).toBe("90");
    expect(card?.querySelector("[data-tap-flash]")).toBeNull();
  });

  it("does not turn an eventless regrouping into an edge before the rewind notice", () => {
    seedCollapsedLands(false);
    const { container } = render(<GroupedLands />);
    act(() => {
      const objects = Object.values(useGameStore.getState().gameState!.objects)
        .map((obj) => obj.id === 11 ? { ...obj, tapped: true } : obj);
      publish(objects, []);
    });
    expect(container.querySelector('[data-permanent-card="11"]')?.getAttribute("data-test-rotate")).toBe("90");
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    act(() => useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 })));
    act(() => seedCollapsedLands(false));
    act(() => seedCollapsedLands(true));
    expect(container.querySelector('[data-permanent-card="11"] [data-tap-flash]')).not.toBeNull();
  });

  it("bounds a new singleton's eligibility even when its old representative stayed untapped", () => {
    seedCollapsedLands(false);
    const first = render(<GroupedLands />);
    first.unmount();
    seedCollapsedLands(true);
    act(() => vi.advanceTimersByTime(5_000));
    const { container } = render(<GroupedLands />);
    expect(container.querySelector('[data-permanent-card="11"]')?.getAttribute("data-test-rotate")).toBe("90");
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
  });

  it.each(["hidden", "veiled"])("does not start a late edge after a %s card becomes visible", (mode) => {
    const visibility = vi.spyOn(document, "visibilityState", "get");
    if (mode === "hidden") visibility.mockReturnValue("hidden");
    if (mode === "veiled") useAnimationStore.setState({ veiledObjectIds: new Set([7]) });
    const { container } = render(<PermanentCard objectId={7} />);
    act(() => seed(true));
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    act(() => {
      visibility.mockReturnValue("visible");
      useAnimationStore.setState({ veiledObjectIds: new Set() });
    });
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    expect(drawn.card.animate?.rotate).toBe(90);
    visibility.mockRestore();
  });

  it("requires a fresh event naming this object, not retained or unrelated tap events", () => {
    const { container } = render(<PermanentCard objectId={7} />);
    act(() => seed(true, 1, false, [{ type: "PermanentTapped", data: { object_id: 8 } }]));
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    act(() => seed(false, 1, false, []));
    const events: GameEvent[] = [{ type: "PermanentTapped", data: { object_id: 7 } }];
    act(() => seed(true, 1, false, events));
    expect(container.querySelector("[data-tap-flash]")).not.toBeNull();
    act(() => seed(false, 1, false, []));
    act(() => useGameStore.setState({ events }));
    act(() => seed(true, 1, false, events));
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
  });

  it("does not replay an unchanged tap when a card remounts", () => {
    const first = render(<PermanentCard objectId={7} />);
    act(() => seed(true));
    first.unmount();
    const { container } = render(<PermanentCard objectId={7} />);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    expect(drawn.card.animate?.rotate).toBe(90);
  });

  it.each([false, true])("fences restored state before the rewind notice, regrouped=%s", (grouped) => {
    seed(true, 1, grouped);
    const { container } = render(grouped ? <GroupedLands /> : <PermanentCard objectId={7} />);
    const rewindCount = useGameStore.getState().rewindCount;

    // P2P publishes the restored snapshot with [] events, then awaits fan-out
    // and its closing snapshot read before announcing the approved takeback.
    act(() => seed(false, 1, grouped, []));
    expect(useGameStore.getState().rewindCount).toBe(rewindCount);
    expect(drawn.card.animate?.rotate).toBe(0);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    act(() => useGameStore.setState({ rewindCount: rewindCount + 1 }));
    expect(container.querySelector("[data-tap-flash]")).toBeNull();

    act(() => seed(true, 1, grouped));
    expect(container.querySelector('[data-permanent-card="7"] [data-tap-flash]')).not.toBeNull();
  });

  it.each([
    { rotation: "mtga", compact: false, angle: 8 },
    { rotation: "mtga", compact: true, angle: 8 },
    { rotation: "classic", compact: true, angle: 12 },
    { rotation: "classic", compact: false, angle: 90 },
  ] as const)("keeps the $rotation compact=$compact peak inside existing clearance", ({ rotation, compact, angle }) => {
    vi.stubGlobal("innerHeight", compact ? 499 : 500);
    usePreferencesStore.setState({ tapRotation: rotation });
    render(<PermanentCard objectId={7} />);
    act(() => seed(true));
    const tapRotate = drawn.turns.at(-1)?.rotate;
    expect(Array.isArray(tapRotate)).toBe(true);
    expect(tapRotate).toHaveLength(3);
    const tapPeak = (tapRotate as number[])[1];
    expect(tapPeak).toBeLessThanOrEqual(angle + reservedOvershoot(angle));
    act(() => seed(false));
    const untapRotate = drawn.turns.at(-1)?.rotate;
    expect(Array.isArray(untapRotate)).toBe(true);
    expect(untapRotate).toHaveLength(3);
    const untapPeak = (untapRotate as number[])[1];
    expect(-untapPeak).toBeLessThanOrEqual(reservedOvershoot(angle));

    // Both full-card and art-crop faces, at every point of the tween sweep.
    const reservedSweep = Math.min(Math.PI / 2, (angle + reservedOvershoot(angle)) * Math.PI / 180);
    for (const [width, height] of [[100, 140], [100, 75]]) {
      const blockPeak = Math.min(reservedSweep, Math.atan2(width, height));
      const inlinePeak = Math.min(reservedSweep, Math.atan2(height, width));
      const block = Math.max(height, width * Math.sin(blockPeak) + height * Math.cos(blockPeak));
      const inline = Math.max(width, height * Math.sin(inlinePeak) + width * Math.cos(inlinePeak));
      for (let i = 0; i <= 200; i++) {
        const radians = (untapPeak + (tapPeak - untapPeak) * i / 200) * Math.PI / 180;
        expect(width * Math.abs(Math.sin(radians)) + height * Math.abs(Math.cos(radians))).toBeLessThanOrEqual(block + 1e-9);
        expect(height * Math.abs(Math.sin(radians)) + width * Math.abs(Math.cos(radians))).toBeLessThanOrEqual(inline + 1e-9);
      }
    }
  });

  it("does not animate a card mounted already tapped", () => {
    seed(true);
    const { container } = render(<PermanentCard objectId={7} />);
    expect(drawn.card.animate?.rotate).toBe(90);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
  });

  it("scales the turn and flash with effects pacing", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0.5, pacingMultipliers: { effects: 0.5, combat: 1, banners: 1 } });
    render(<PermanentCard objectId={7} />);
    act(() => seed(true));
    expect(drawn.turnTransition).toMatchObject({ duration: 0.055 });
    expect(drawn.flash.transition).toMatchObject({ duration: 0.075 });
  });

  it.each(["reduced motion", "global instant", "effects instant"])("keeps main's spring without an edge flash for %s", (mode) => {
    if (mode === "reduced motion") drawn.reduced = true;
    if (mode === "global instant") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    if (mode === "effects instant") usePreferencesStore.setState({ pacingMultipliers: { effects: 0, combat: 1, banners: 1 } });
    const { container } = render(<PermanentCard objectId={7} />);
    act(() => seed(true));
    expect(drawn.card.animate?.rotate).toBe(90);
    expect(drawn.card.transition?.rotate).toEqual(PERMANENT_SPRING);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
  });

  it.each(["session", "rewind", "incarnation"])("does not mistake a changed %s for a tap", (boundary) => {
    const { container } = render(<PermanentCard objectId={7} />);
    act(() => {
      if (boundary === "session") useGameStore.setState((s) => ({ gameSessionGeneration: s.gameSessionGeneration + 1 }));
      if (boundary === "rewind") useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 }));
      seed(true, boundary === "incarnation" ? 2 : 1);
    });
    expect(drawn.card.animate?.rotate).toBe(90);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
  });
});
