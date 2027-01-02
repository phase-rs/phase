import { cleanup, render } from "@testing-library/react";
import { act, type RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../adapter/types";
import { normalizeEvents } from "../../animation/eventNormalizer";
import { stepLandings } from "../../animation/stepLandings";
import type { AnimationStep } from "../../animation/types";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay";
import { currentSnapshot } from "../../hooks/useGameDispatch";
import { useAnimationStore } from "../../stores/animationStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { stepsOf } from "../../test/preventedDamageBatches";
import { MatchFx } from "../MatchFx";

vi.mock("../../components/animation/ParticleCanvas.tsx", () => ({ ParticleCanvas: () => null }));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const has = (kind: string) => document.querySelector(`.fx-${kind}`) !== null;
const combo = () => document.querySelector(".fx-combo")?.textContent ?? null;

beforeEach(() => {
  vi.useFakeTimers();
  currentSnapshot.clear();
  useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
  usePreferencesStore.setState({ vfxQuality: "full", animationSpeedMultiplier: 1 });
});
afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.clearAllTimers();
  vi.useRealTimers();
});

// The real normalizer, store and overlay: only the overlay reports a landing.
describe("match effects under the real presentation", () => {
  const lifelinkHit: GameEvent[] = [
    { type: "LifeChanged", data: { player_id: 1, amount: -3, new_total: { total: 17 }, damage_source: 11 } },
    { type: "DamageDealt", data: { source_id: 11, target: { Player: 1 }, amount: 3, is_combat: true } },
    { type: "LifeChanged", data: { player_id: 0, amount: 3, new_total: { total: 23 }, damage_source: 11 } },
  ];
  const at = (left: number, top: number, width: number, height: number) => (node: HTMLElement | null) => {
    if (!node) return;
    node.getBoundingClientRect = () => new DOMRect(left, top, width, height);
    Object.defineProperty(node, "offsetWidth", { value: width, configurable: true });
  };
  const play = (events: GameEvent[], attackerOnBoard = true) => {
    render(
      <>
        <MatchFx />
        <AnimationOverlay containerRef={containerRef} />
        <div data-player-hud="0" ref={at(300, 600, 200, 60)} />
        <div data-player-hud="1" ref={at(300, 10, 200, 60)} />
        {attackerOnBoard && <div data-object-id="11" data-permanent-card="11" ref={at(40, 300, 63, 88)} />}
      </>,
    );
    const steps = normalizeEvents(events);
    act(() => useAnimationStore.getState().enqueueSteps(steps, 1));
    return steps;
  };
  const until = (done: () => boolean) => {
    let finished = done();
    expect(finished).toBe(false);
    for (let ms = 0; ms < 10_000 && !finished; ms += 10) {
      act(() => { vi.advanceTimersByTime(10); });
      finished = done();
    }
    expect(finished).toBe(true);
  };

  it.each([0.5, 1.5])("strikes on contact and heals on the gain's own landing (pace %s)", (animationSpeedMultiplier) => {
    usePreferencesStore.setState({ animationSpeedMultiplier });
    const steps = play(lifelinkHit);
    const seen: string[] = [];
    for (const step of steps) {
      const landings = stepLandings(step.effects);
      for (const effect of step.effects) {
        if (landings.isPending(effect)) landings.whenHit(effect, () => seen.push(`contact, strike drawn: ${has("strike")}`));
        else if (effect.event.type === "LifeChanged" && effect.event.data.amount > 0) {
          landings.whenLife(effect, () => seen.push(`gain, heal drawn: ${has("heal")}`));
        }
      }
    }
    until(() => {
      // In flight: nothing has touched the player yet.
      if (seen.length === 0) expect([has("strike"), has("heal")]).toEqual([false, false]);
      return seen.length === 2;
    });
    // The gain lands inside its hit's landing, so either may be heard first.
    expect(seen.sort()).toEqual(["contact, strike drawn: true", "gain, heal drawn: true"]);
  });

  it("strikes at once when the attacker is not on screen, as the presentation then lands it", () => {
    play(lifelinkHit, false);
    expect(has("strike")).toBe(true);
  });

  it.each([
    ["the queue is cleared", () => useAnimationStore.getState().clearQueue()],
    ["an undo starts", () => useGameStore.setState((state) => ({ pendingUndoId: (state.pendingUndoId ?? 0) + 1 }))],
    ["the match is replaced", () => useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }))],
  ])("leaves nothing behind when %s, before contact or after", (_, cancel) => {
    play(lifelinkHit);
    act(cancel);
    act(() => { vi.advanceTimersByTime(3000); });
    expect(document.querySelector(".fx")).toBeNull();
    cleanup();

    play(lifelinkHit);
    until(() => has("strike"));
    act(cancel);
    expect(document.querySelector(".fx")).toBeNull();
    act(() => { vi.advanceTimersByTime(3000); });
    expect(document.querySelector(".fx")).toBeNull();
  });
});

describe("the combo", () => {
  /** Shows steps with each hit landing when the test says so. */
  const show = (step: AnimationStep) => {
    act(() => useAnimationStore.setState((state) => ({
      activeStep: { ...state.activeStep, ...step } as typeof state.activeStep,
      activeGeneration: state.activeGeneration + 1,
    })));
    const landings = stepLandings(step.effects);
    return step.effects.filter((effect) => landings.isPending(effect))
      .map((effect) => () => act(() => landings.registerHit(effect, () => {})()));
  };

  const landAll = (steps: AnimationStep[]) => {
    const { container } = render(<><MatchFx /><div data-player-hud="0" /><div data-player-hud="1" /></>);
    const shown: Array<string | null> = [];
    for (const step of steps) for (const land of show(step)) { land(); shown.push(combo()); }
    return { container, shown };
  };

  it("counts nothing for a swarm prevented in full", () => {
    const steps = stepsOf("fog_swarm")[0]!;
    expect(steps.flatMap(({ effects }) => effects).find(({ event }) => event.type === "GroupedDamageFlurry")?.event)
      .toMatchObject({ data: { hit_count: 12, damaging_hit_count: 0 } });
    const { container, shown } = landAll(steps);
    expect(shown.length).toBeGreaterThan(0);
    expect(shown.every((text) => text === null)).toBe(true);
    expect(container.querySelector(".fx-strike")).toBeNull();
  });

  it("counts only the hits that landed in a partly prevented swarm", () => {
    const steps = stepsOf("elves_mending_hands")[0]!;
    expect(steps.flatMap(({ effects }) => effects).find(({ event }) => event.type === "GroupedDamageFlurry")?.event)
      .toMatchObject({ data: { total_damage: 8, hit_count: 12, damaging_hit_count: 8 } });
    expect(landAll(steps).shown.at(-1)).toBe("×8");
  });

  const hitMe = (source_id: number, amount: number) =>
    ({ event: { type: "DamageDealt", data: { source_id, target: { Player: 0 }, amount, is_combat: true } }, duration: 300 }) as const;

  it("grows hit by hit, as each lands", () => {
    render(<><MatchFx /><div data-player-hud="0" /></>);
    const [first, second, third] = show({ effects: [hitMe(1, 1), hitMe(2, 1), hitMe(3, 1)], duration: 300 });
    first();
    expect(combo()).toBeNull();
    second();
    expect(combo()).toBe("×2");
    third();
    expect(combo()).toBe("×3");
  });

  it("flashes the screen as hard as the heaviest blow so far, never their sum", () => {
    render(<><MatchFx /><div data-player-hud="0" /></>);
    const [light, heavy, last] = show({ effects: [hitMe(1, 2), hitMe(2, 6), hitMe(3, 2)], duration: 300 });
    const flash = () => document.querySelector<HTMLElement>(".fx-hurt")?.dataset.weight;
    light();
    expect(flash()).toBe("light");
    heavy();
    last();
    expect(flash()).toBe("heavy");
    expect(document.querySelectorAll(".fx-hurt")).toHaveLength(1);
  });
});
