import { act, cleanup, render } from "@testing-library/react";
import type * as Motion from "framer-motion";
import type { HTMLAttributes } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { BattlefieldRow } from "../BattlefieldRow.tsx";
import { PermanentCard } from "../PermanentCard.tsx";
import { PERMANENT_SPRING } from "../tapGeometry.ts";

interface MotionSpec {
  animate?: Record<string, unknown>;
  transition?: Record<string, unknown>;
}
const drawn = vi.hoisted(() => ({ reduced: false, compact: false, card: {} as MotionSpec, flash: {} as MotionSpec }));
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
    return <div {...rest as HTMLAttributes<HTMLDivElement>} ref={ref} />;
  });
  return {
    ...actual,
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
  const gameState = buildGameState({ objects: buildObjectMap(...objects), battlefield: objects.map((obj) => obj.id) });
  useGameStore.getState().commitEngineSnapshot({
    state: gameState, legalResult: { actions: [], autoPassRecommended: false }, seq: nextSnapshotSeq(),
  }, { events: events ?? [{ type: tapped ? "PermanentTapped" : "PermanentUntapped", data: { object_id: 7 } }] });
}

function GroupedLands() {
  const state = useGameStore((s) => s.gameState);
  return <BattlefieldRow groups={buildPlayerBattlefieldView(state, 0, false).lands} rowType="lands" />;
}

// Independent first-peak calculation: the renderer must fit main's spring envelope.
function reservedOvershoot(angle: number): number {
  const { damping, stiffness, mass } = PERMANENT_SPRING;
  return angle * (1 + Math.exp(-Math.PI * damping / Math.sqrt(4 * stiffness * mass - damping ** 2)) - 1);
}

beforeEach(() => {
  vi.useFakeTimers();
  drawn.reduced = false;
  drawn.compact = false;
  drawn.card = {};
  drawn.flash = {};
  useGameStore.getState().reset();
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
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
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
