import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type * as Motion from "framer-motion";
import type { HTMLAttributes } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject } from "../../../adapter/types.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { BattlefieldRow } from "../BattlefieldRow.tsx";
import { BattlefieldZoneOverflow } from "../BattlefieldZoneOverflow.tsx";
import { inspectTapEdgeRecordsForTests, PermanentCard } from "../PermanentCard.tsx";
import { PERMANENT_SPRING } from "../tapGeometry.ts";

interface MotionSpec {
  animate?: Record<string, unknown>;
  transition?: Record<string, unknown>;
}
const drawn = vi.hoisted(() => ({
  reduced: false, compact: false, card: {} as MotionSpec, flash: {} as MotionSpec,
  turns: [] as { element: Element; rotate: unknown }[],
}));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof Motion>();
  // vi.mock runs before static React bindings have initialized.
  const React = await import("react");
  const Div = React.forwardRef<HTMLDivElement, Record<string, unknown>>((props, ref) => {
    const spec = { animate: props.animate, transition: props.transition } as MotionSpec;
    if (props["data-permanent-card"] === 7) drawn.card = spec;
    if (props["data-tap-flash"] !== undefined) drawn.flash = spec;
    const rest = { ...props };
    for (const key of ["animate", "transition", "initial", "exit", "layoutId", "whileHover", "whileTap"]) delete rest[key];
    return <div {...rest as HTMLAttributes<HTMLDivElement>} ref={ref}
      data-test-rotate={props["data-permanent-card"] === undefined ? undefined : JSON.stringify(spec.animate?.rotate)} />;
  });
  return {
    ...actual,
    animate: (element: Element, keyframes: { rotate: unknown }) => {
      drawn.turns.push({ element, rotate: keyframes.rotate });
      return { stop() {} };
    },
    motion: new Proxy(actual.motion, {
      get: (target, property, receiver) => property === "div" ? Div : Reflect.get(target, property, receiver),
    }),
    useReducedMotion: () => drawn.reduced,
  };
});
vi.mock("../../card/CardImage.tsx", () => ({ CardImage: () => <div /> }));
vi.mock("../../../hooks/useIsCompactHeight.ts", () => ({ useIsCompactHeight: () => drawn.compact }));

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

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  vi.useFakeTimers();
  drawn.reduced = false;
  drawn.compact = false;
  drawn.card = {};
  drawn.flash = {};
  drawn.turns = [];
  useGameStore.getState().reset();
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
  useGameStore.getState().reset();
  useAnimationStore.setState({ veiledObjectIds: new Set() });
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("PermanentCard tap edges", () => {
  it.each(["classic", "mtga"] as const)("turns and flashes on tap and untap without changing the %s resting angle", (tapRotation) => {
    usePreferencesStore.setState({ tapRotation });
    const angle = tapRotation === "classic" ? 90 : 17;
    const overshoot = Math.min(5, reservedOvershoot(angle));
    const { container } = render(<PermanentCard objectId={7} />);
    expect(container.querySelector("[data-tap-flash]")).toBeNull();

    act(() => seed(true));
    expect(drawn.card.animate?.rotate).toEqual([null, angle + overshoot, angle]);
    expect(drawn.card.transition?.rotate).toMatchObject({ duration: 0.22, times: [0, 0.7, 1] });
    expect(container.querySelector("[data-tap-flash]")).not.toBeNull();
    expect(drawn.flash.transition).toMatchObject({ duration: 0.3 });
    expect(drawn.flash.animate).toEqual({ opacity: 0 });

    act(() => vi.advanceTimersByTime(300));
    expect(container.querySelector("[data-tap-flash]")).toBeNull();
    expect(drawn.card.animate?.rotate).toBe(angle);
    act(() => seed(false));
    expect(drawn.card.animate?.rotate).toEqual([null, -overshoot, 0]);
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
    expect(drawn.card.animate?.rotate).toEqual([0, 95, 90]);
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

  it.each([false, true])("animates a fresh member merging into a tapped=%s collapsed pile once", (tapped) => {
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
    act(() => vi.advanceTimersByTime(300));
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

  it("turns and flashes both the crowded overview and its open drawer on tap and untap", () => {
    seedCreatures(false, []);
    const { container } = render(<CrowdedCreatures />);
    fireEvent.click(screen.getByRole("button", { name: /open creatures drawer/i }));
    const drawer = screen.getByRole("dialog");
    expect(document.querySelectorAll('[data-permanent-card="7"]').length).toBe(2);

    for (const tapped of [true, false]) {
      act(() => seedCreatures(tapped, [{
        type: tapped ? "PermanentTapped" : "PermanentUntapped", data: { object_id: 7 },
      }]));
      for (const surface of [container, drawer]) {
        const card = surface.querySelector('[data-permanent-card="7"]');
        expect(card?.getAttribute("data-test-rotate")).toBe(JSON.stringify(tapped ? [null, 95, 90] : [null, -5, 0]));
        expect(card?.querySelector("[data-tap-flash]")).not.toBeNull();
      }
      act(() => vi.advanceTimersByTime(300));
    }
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
    { rotation: "mtga", compact: false, angle: 17 },
    { rotation: "mtga", compact: true, angle: 12 },
    { rotation: "classic", compact: true, angle: 12 },
    { rotation: "classic", compact: false, angle: 90 },
  ] as const)("keeps the $rotation compact=$compact peak inside existing clearance", ({ rotation, compact, angle }) => {
    drawn.compact = compact;
    usePreferencesStore.setState({ tapRotation: rotation });
    render(<PermanentCard objectId={7} />);
    act(() => seed(true));
    const tapRotate = drawn.card.animate?.rotate;
    expect(Array.isArray(tapRotate)).toBe(true);
    expect(tapRotate).toHaveLength(3);
    const tapPeak = (tapRotate as number[])[1];
    expect(tapPeak).toBeLessThanOrEqual(angle + reservedOvershoot(angle));
    act(() => seed(false));
    const untapRotate = drawn.card.animate?.rotate;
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
    expect(drawn.card.transition?.rotate).toMatchObject({ duration: 0.055 });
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
