import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState } from "../../../adapter/types.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import {
  getTargetsIllegalCuesSnapshot,
  holdTargetsIllegal,
  resetTargetsIllegalCues,
  targetsIllegalHoldFor,
} from "../../../animation/targetsIllegalCues.ts";
import type { StepEffect } from "../../../animation/types.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";
import { CastArcAnimation } from "../CastArcAnimation.tsx";
import type { CardVfxLayerHandle } from "../cardVfx/CardVfxLayer.tsx";
import type { CardVfxSpec } from "../cardVfx/cardVfxSpecs.ts";

const layer = vi.hoisted(() => ({
  present: vi.fn<(spec: CardVfxSpec, classic: () => void, onImpact?: () => void) => void>(),
}));

vi.mock("../cardVfx/CardVfxLayer.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../cardVfx/CardVfxLayer.tsx")>();
  const { createElement, forwardRef, useImperativeHandle } = await import("react");
  return {
    ...actual,
    cardVfxSupported: () => true,
    CardVfxLayer: forwardRef<CardVfxLayerHandle>((_props, ref) => {
      useImperativeHandle(ref, () => ({ present: layer.present }));
      return createElement("canvas", { "data-card-vfx": "" });
    }),
  };
});

vi.mock("../CastArcAnimation.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../CastArcAnimation.tsx")>();
  return { ...actual, CastArcAnimation: vi.fn(() => null) };
});

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => false,
}));
vi.mock("../MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});

const BOLT = 70;
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const boltStack = buildGameObject({
  id: BOLT, card_id: 70, name: "Lightning Bolt", zone: "Stack",
  owner: 0, controller: 0, display_visible_to_viewer: true,
});
const boltGraveyard = { ...boltStack, zone: "Graveyard" as const };
const boltExile = { ...boltStack, zone: "Exile" as const };
const boltEntry = buildStackEntry({
  id: BOLT,
  source_id: BOLT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [{ Object: 150 }] } } },
});
const exit: GameEvent = { type: "ZoneChanged", data: { object_id: BOLT, from: "Stack", to: "Graveyard" } };

function states(): { pre: GameState; post: GameState; movedOn: GameState } {
  return {
    pre: buildGameState({ objects: buildObjectMap(boltStack), stack: [boltEntry] }),
    post: buildGameState({ objects: buildObjectMap(boltGraveyard), stack: [] }),
    movedOn: buildGameState({ objects: buildObjectMap(boltExile), stack: [] }),
  };
}

function mountEntry(): void {
  const entry = document.createElement("div");
  entry.setAttribute("data-stack-entry", String(BOLT));
  entry.getBoundingClientRect = () => new DOMRect(100, 100, 80, 120);
  document.body.append(entry);
}

function seed(pre: GameState, post: GameState): void {
  mountEntry();
  useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: 0 });
  act(() => {
    const animation = useAnimationStore.getState();
    animation.clearQueue();
    animation.setAnimationNewState(post);
    animation.enqueueSteps([{
      effects: [{ event: exit, duration: 500, boardFlightPacing: 1 }],
      duration: 500,
    }], 1);
  });
  render(<AnimationOverlay containerRef={containerRef} />);
}

function commit(state: GameState, seq: number, events: GameEvent[] = []) {
  act(() => {
    useGameStore.getState().commitEngineSnapshot(
      { state, seq, legalResult: buildLegalActionsResult() },
      { events, presentedEvents: events },
    );
  });
}

function classicArcs() {
  return vi.mocked(CastArcAnimation).mock.calls;
}

function launched(style: "classic" | "webgl"): boolean {
  return style === "webgl" ? layer.present.mock.calls.length > 0 : classicArcs().length > 0;
}

function settleLaunch(style: "classic" | "webgl"): void {
  if (style === "webgl") {
    const offered = layer.present.mock.calls[0]?.[0];
    if (offered?.kind === "flight") act(() => offered.board?.complete?.());
    return;
  }
  const arc = classicArcs()[0]?.[0];
  act(() => arc?.onComplete());
}

function resetAll(): void {
  cleanup();
  cancelPresentationTails();
  resetTargetsIllegalCues();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  document.body.replaceChildren();
}

beforeEach(() => {
  vi.useFakeTimers();
  resetAll();
  layer.present.mockReset();
  vi.mocked(CastArcAnimation).mockClear();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
  });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
});

afterEach(() => {
  resetAll();
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("board flights wait for an all-targets-illegal hold", () => {
  it.each(["classic", "webgl"] as const)("starts at the hold's end and not at the commit (%s)", (style) => {
    usePreferencesStore.setState({ cardAnimationStyle: style });
    const { pre, post } = states();
    const hold = holdTargetsIllegal(BOLT, 1)!;
    seed(pre, post);
    commit(post, 1, [exit]);

    expect(launched(style)).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(true);

    act(() => { vi.advanceTimersByTime(449); });
    expect(launched(style)).toBe(false);
    act(() => { vi.advanceTimersByTime(1); });
    expect(launched(style)).toBe(true);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    hold.cancel();
    settleLaunch(style);
  });

  it.each(["classic", "webgl"] as const)("never starts and releases the veil on cancel (%s)", (style) => {
    usePreferencesStore.setState({ cardAnimationStyle: style });
    const { pre, post } = states();
    const hold = holdTargetsIllegal(BOLT, 1)!;
    seed(pre, post);
    commit(post, 1, [exit]);

    expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(true);
    act(() => hold.cancel());

    expect(launched(style)).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(false);
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it.each(["classic", "webgl"] as const)("completes and cancels the hold when the card moves on during it (%s)", (style) => {
    usePreferencesStore.setState({ cardAnimationStyle: style });
    const { pre, post, movedOn } = states();
    const hold = holdTargetsIllegal(BOLT, 1)!;
    seed(pre, post);
    commit(post, 1, [exit]);

    expect(launched(style)).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(true);

    commit(movedOn, 2);

    expect(launched(style)).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(false);
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    hold.cancel();
  });

  it("keeps a normal flight veiled through its wait and launch, with no uncovered handoff", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const { pre, post } = states();
    const reportEffect: StepEffect = {
      event: { type: "StackResolved", data: { object_id: BOLT, outcome: "AllTargetsIllegal" } },
      duration: 0,
      displayOnly: true,
      targetsIllegalPacing: 1,
    };
    mountEntry();
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: 0 });
    act(() => {
      const animation = useAnimationStore.getState();
      animation.clearQueue();
      animation.setAnimationNewState(post);
      animation.enqueueSteps([{
        effects: [reportEffect, { event: exit, duration: 500, boardFlightPacing: 1 }],
        duration: 500,
      }], 1);
    });
    render(<AnimationOverlay containerRef={containerRef} />);

    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Stack")).toBe(false);

    commit(post, 1, [exit]);
    expect(launched("classic")).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Stack")).toBe(true);

    const uncovered: boolean[] = [];
    const unsubscribe = useAnimationStore.subscribe((state) => {
      uncovered.push(!flightVeilCovers(state, BOLT, "Graveyard"));
    });
    act(() => { vi.advanceTimersByTime(449); });
    expect(uncovered).not.toContain(true);
    act(() => { vi.advanceTimersByTime(1); });
    expect(launched("classic")).toBe(true);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(uncovered).not.toContain(true);
    unsubscribe();

    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Stack")).toBe(true);
    expect(useAnimationStore.getState().flightVeilScopes.get(BOLT)?.has("except-Stack")).toBe(false);
    expect(useAnimationStore.getState().flightVeilScopes.get(BOLT)?.has("all")).toBe(true);
    settleLaunch("classic");
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(false);
  });

  it("takes the flight's veil before the hold veil when the commit lands after the hold clock", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const { pre, post } = states();
    const reportEffect: StepEffect = {
      event: { type: "StackResolved", data: { object_id: BOLT, outcome: "AllTargetsIllegal" } },
      duration: 0,
      displayOnly: true,
      targetsIllegalPacing: 0.5,
    };
    mountEntry();
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: 0 });
    act(() => {
      const animation = useAnimationStore.getState();
      animation.clearQueue();
      animation.setAnimationNewState(post);
      animation.enqueueSteps([{
        effects: [reportEffect, { event: exit, duration: 500, boardFlightPacing: 1 }],
        duration: 500,
      }], 1);
    });
    render(<AnimationOverlay containerRef={containerRef} />);
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();

    act(() => { vi.advanceTimersByTime(600); });
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
    expect(launched("classic")).toBe(false);

    const uncovered: boolean[] = [];
    const unsubscribe = useAnimationStore.subscribe((state) => {
      uncovered.push(!flightVeilCovers(state, BOLT, "Graveyard"));
    });
    commit(post, 1, [exit]);
    unsubscribe();

    expect(uncovered).not.toContain(true);
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
    expect(launched("classic")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Stack")).toBe(true);
    settleLaunch("classic");
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(false);
  });

  it.each(["classic", "webgl"] as const)("launches a flight with no hold unchanged (%s)", (style) => {
    usePreferencesStore.setState({ cardAnimationStyle: style });
    const { pre, post } = states();
    seed(pre, post);
    commit(post, 1, [exit]);

    expect(launched(style)).toBe(true);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(true);
    settleLaunch(style);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(false);
  });
});
