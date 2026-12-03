import { cleanup, render, screen } from "@testing-library/react";
import { act } from "react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import type { AnimationStep } from "../../../animation/types.ts";
import { CARD_SLAM_FLIGHT_MS, GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS } from "../../../animation/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { LifeTotal } from "../../controls/LifeTotal.tsx";
import { AnimationOverlay } from "../AnimationOverlay.tsx";

vi.mock("../ParticleCanvas.tsx", () => ({ ParticleCanvas: () => null }));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

/** One attacker connecting with a player: the engine's event pair for that hit. */
function combatHit(sourceId: number, playerId: number, amount: number, newTotal: number): GameEvent[] {
  return [
    {
      type: "DamageDealt",
      data: { source_id: sourceId, target: { Player: playerId }, amount, is_combat: true },
    },
    { type: "LifeChanged", data: { player_id: playerId, amount: -amount, new_total: newTotal } },
  ];
}

function setLife(playerId: number, life: number) {
  useGameStore.setState((state) => {
    const previous = state.gameState ?? buildGameState();
    const players = previous.players.map(
      (player, index) => (index === playerId ? { ...player, life } : player),
    );
    return { gameState: { ...previous, players } };
  });
}

function playSteps(steps: AnimationStep[]) {
  act(() => {
    useAnimationStore.getState().enqueueSteps(steps, 1);
  });
}

/**
 * Reproduces the reported combat: three 2/2s swing into a player at 20, and the
 * engine's snapshot is only committed once every step has played. The readout has
 * to tick per landed hit rather than hold at 20 and then jump to 14.
 */
describe("life totals during a damage animation", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    currentSnapshot.clear();
    useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
    usePreferencesStore.setState({ vfxQuality: "full", animationSpeedMultiplier: 1 });
    setLife(1, 20);
  });

  afterEach(() => {
    cleanup();
    useAnimationStore.getState().clearQueue();
    useGameStore.getState().reset();
    currentSnapshot.clear();
    vi.clearAllTimers();
    vi.useRealTimers();
  });

  it("ticks down once per landed hit while the snapshot still reads 20", () => {
    const steps = normalizeEvents([
      ...combatHit(11, 1, 2, 18),
      ...combatHit(12, 1, 2, 16),
      ...combatHit(13, 1, 2, 14),
    ]);
    expect(steps).toHaveLength(3);

    render(
      <>
        <AnimationOverlay containerRef={containerRef} />
        <LifeTotal playerId={1} hideLabel />
      </>,
    );
    expect(screen.getByText("20")).toBeInTheDocument();

    playSteps(steps);
    for (const expected of ["18", "16", "14"]) {
      act(() => {
        vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS);
      });
      expect(screen.getByText(expected)).toBeInTheDocument();
      // The snapshot is still the pre-combat one — the tick came from the
      // engine's own per-event total, not from an early commit.
      expect(useGameStore.getState().gameState?.players[1].life).toBe(20);
      act(() => {
        vi.advanceTimersByTime(steps[0].duration);
      });
    }
  });

  it("holds the last landed total after the queue drains, until the snapshot commits", () => {
    const steps = normalizeEvents(combatHit(11, 1, 2, 18));

    render(
      <>
        <AnimationOverlay containerRef={containerRef} />
        <LifeTotal playerId={1} hideLabel />
      </>,
    );

    playSteps(steps);
    act(() => {
      vi.advanceTimersByTime(steps[0].duration * 2);
    });

    // `advanceStep` clears the active step on the overlay's own timer while the
    // dispatcher commits on a separate one; the readout must not flicker back to
    // 20 in whatever order those two land.
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(screen.getByText("18")).toBeInTheDocument();

    act(() => {
      setLife(1, 18);
      useGameStore.setState((state) => ({ engineCommitEpoch: state.engineCommitEpoch + 1 }));
    });
    expect(screen.getByText("18")).toBeInTheDocument();
  });

  it("does not let a delayed hit overwrite a newer committed snapshot", () => {
    const steps = normalizeEvents(combatHit(11, 1, 2, 18));

    render(
      <>
        <AnimationOverlay containerRef={containerRef} />
        <LifeTotal playerId={1} hideLabel />
      </>,
    );

    playSteps(steps);

    // The hit has not landed yet, but a newer engine snapshot has. The delayed
    // impact still describes epoch 1 and must not be promoted into epoch 2.
    act(() => {
      setLife(1, 17);
      useGameStore.setState((state) => ({ engineCommitEpoch: state.engineCommitEpoch + 1 }));
      vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS);
    });

    expect(screen.getByText("17")).toBeInTheDocument();
    expect(screen.queryByText("18")).not.toBeInTheDocument();
  });

  it("keeps the snapshot value for an event carrying no engine total", () => {
    const steps = normalizeEvents([
      {
        type: "DamageDealt",
        data: { source_id: 11, target: { Player: 1 }, amount: 2, is_combat: true },
      },
      // A peer older than `new_total` sends the amount alone; deriving 18 from it
      // is exactly what must not happen.
      { type: "LifeChanged", data: { player_id: 1, amount: -2 } },
    ]);

    render(
      <>
        <AnimationOverlay containerRef={containerRef} />
        <LifeTotal playerId={1} hideLabel />
      </>,
    );

    playSteps(steps);
    act(() => {
      vi.advanceTimersByTime(steps[0].duration * 2);
    });

    expect(screen.getByText("20")).toBeInTheDocument();
    expect(screen.queryByText("18")).not.toBeInTheDocument();
  });

  it.each([[-3, 27], [3, 33]])("keeps all four actual HUD numbers coherent for a shared change %i", (amount, total) => {
    const snapshot = (current: number) => gameStateFactory.withPlayers(
      { id: 0, life: current - 15 }, { id: 1, life: 15 },
      { id: 2, life: 15 }, { id: 3, life: 15 },
    ).build({ derived: { shared_life: [
      { members: [0, 1], current, starting: 30 },
      { members: [2, 3], current: 30, starting: 30 },
    ] } });
    useGameStore.setState({ gameState: snapshot(30) });
    render(<>
      <AnimationOverlay containerRef={containerRef} />
      {[0, 1, 2, 3].map((id) => <div key={id} data-testid={`plate-${id}`}><LifeTotal playerId={id} hideLabel /></div>)}
    </>);
    const readings = () => [0, 1, 2, 3].map((id) => screen.getByTestId(`plate-${id}`).textContent);
    expect(readings()).toEqual(["30", "30", "30", "30"]);
    const steps = normalizeEvents(amount < 0 ? combatHit(11, 0, 3, total) : [
      { type: "LifeChanged", data: { player_id: 0, amount, new_total: total } },
    ]);
    playSteps(steps);
    expect(readings()).toEqual(["30", "30", "30", "30"]);
    act(() => { vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS); });
    expect(readings()).toEqual([String(total), String(total), "30", "30"]);
    expect(useGameStore.getState().gameState?.derived?.shared_life?.[0].current).toBe(30);
    act(() => { vi.advanceTimersByTime(steps.reduce((sum, step) => sum + step.duration, 0) * 2); });
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(readings()).toEqual([String(total), String(total), "30", "30"]);
    act(() => useGameStore.setState({ gameState: snapshot(total), engineCommitEpoch: 2 }));
    expect(readings()).toEqual([String(total), String(total), "30", "30"]);
  });

  it.each([2, 3])("keeps the latest shared combat reading when the final hit is on P%i", (lastHead) => {
    // Secure the Wastes: "Create X 1/1 white Warrior creature tokens." X=24.
    // After summoning sickness expires, all attack unblocked, twelve per head.
    // CR 805.10b + CR 510.1b + CR 510.2 + CR 810.9: individual hits, one shared pool.
    const targets = [...Array.from({ length: 11 }, () => [2, 3]).flat(), 5 - lastHead, lastHead];
    const warriors = targets.map((_, index) => gameObjectFactory.creature(1, 1)
      .named("Warrior").ownedBy(0).onBattlefield().tapped().colored("White")
      .withId(100 + index).build({
        is_token: true,
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Warrior"] },
      }));
    const snapshot = (afterCombat: boolean) => gameStateFactory.withPlayers(
      { id: 0, life: 15 }, { id: 1, life: 15 },
      { id: 2, life: afterCombat ? 3 : 15 }, { id: 3, life: afterCombat ? 3 : 15 },
    ).withObjects(...warriors).onTurn(2).build({ derived: { shared_life: [
      { members: [0, 1], current: 30, starting: 30 },
      { members: [2, 3], current: afterCombat ? 6 : 30, starting: 30 },
    ] } });
    const events: GameEvent[] = targets.flatMap((head, index) => combatHit(warriors[index].id, head, 1, 29 - index));
    // Engine aggregates retain first-recipient order, not last-hit order.
    for (const head of [2, 3]) {
      const source_amounts: [number, number][] = warriors.flatMap((warrior, index) =>
        targets[index] === head ? [[warrior.id, 1] as [number, number]] : []);
      expect(source_amounts).toHaveLength(12);
      events.push({ type: "CombatDamageDealtToPlayer", data: { player_id: head, total_damage: 12, source_amounts } });
    }
    useGameStore.setState({ gameState: snapshot(false) });
    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(2);
    expect(steps.map((step) => step.effects[0].event)).toEqual([2, 3].map((head) => ({
      type: "GroupedDamageFlurry",
      data: {
        player_id: head,
        source_ids: warriors.filter((_, index) => targets[index] === head).map((warrior) => warrior.id),
        total_damage: 12, hit_count: 12,
      },
    })));
    render(<>
      <AnimationOverlay containerRef={containerRef} />
      {[0, 1, 2, 3].map((id) => <div key={id} data-testid={`plate-${id}`}><LifeTotal playerId={id} hideLabel /></div>)}
    </>);
    const readings = () => [0, 1, 2, 3].map((id) => screen.getByTestId(`plate-${id}`).textContent);
    expect(readings()).toEqual(["30", "30", "30", "30"]);
    const impacts: number[][] = [];
    const unsubscribe = useAnimationStore.subscribe((state, previous) => {
      if (state.displayedLife && state.displayedLife !== previous.displayedLife) {
        impacts.push([state.displayedLife.totals.get(2)!, state.displayedLife.totals.get(3)!]);
      }
    });
    try {
      playSteps(steps);
      act(() => { vi.advanceTimersByTime(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS); });
      const firstReading = lastHead === 2 ? "6" : "7";
      expect(readings()).toEqual(["30", "30", firstReading, firstReading]);
      act(() => { vi.advanceTimersByTime(steps[0].duration - GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS); });
      act(() => { vi.advanceTimersByTime(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS); });
      expect(readings()).toEqual(["30", "30", "6", "6"]);
      expect(useGameStore.getState().gameState?.derived?.shared_life?.[1].current).toBe(30);
      act(() => { vi.advanceTimersByTime(steps[1].duration); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      expect(useAnimationStore.getState().queue).toEqual([]);
      expect(readings()).toEqual(["30", "30", "6", "6"]);
      act(() => useGameStore.setState({ gameState: snapshot(true), engineCommitEpoch: 2 }));
      expect(readings()).toEqual(["30", "30", "6", "6"]);
      act(() => { vi.advanceTimersByTime(1000); });
      expect(readings()).toEqual(["30", "30", "6", "6"]);
      expect(impacts).toEqual(lastHead === 2 ? [[6, 6]] : [[7, 7], [6, 6]]);
    } finally {
      unsubscribe();
    }
  });

  it("keeps shared snapshots for missing totals and ignores a stale impact after commit", () => {
    const snapshot = (current: number) => gameStateFactory.withPlayers(0, 1, 2, 3).build({
      derived: { shared_life: [
        { members: [0, 1], current, starting: 30 },
        { members: [2, 3], current: 30, starting: 30 },
      ] },
    });
    useGameStore.setState({ gameState: snapshot(30) });
    render(<><AnimationOverlay containerRef={containerRef} />
      {[0, 1, 2, 3].map((id) => <div key={id} data-testid={`plate-${id}`}><LifeTotal playerId={id} hideLabel /></div>)}
    </>);
    playSteps(normalizeEvents([{ type: "LifeChanged", data: { player_id: 0, amount: -3 } }]));
    act(() => { vi.advanceTimersByTime(1000); });
    expect(screen.getByTestId("plate-0").textContent).toBe("30");
    expect(screen.getByTestId("plate-1").textContent).toBe("30");
    playSteps(normalizeEvents(combatHit(11, 0, 3, 27)));
    act(() => {
      useGameStore.setState({ gameState: snapshot(35), engineCommitEpoch: 2 });
      vi.advanceTimersByTime(1000);
    });
    expect(screen.getByTestId("plate-0").textContent).toBe("35");
    expect(screen.getByTestId("plate-1").textContent).toBe("35");
    expect(screen.getByTestId("plate-2").textContent).toBe("30");
    expect(screen.getByTestId("plate-3").textContent).toBe("30");
    expect(screen.queryByText("27")).not.toBeInTheDocument();
  });

  it("keeps infinity ahead of finite impacts and no-life seats on their library clock", () => {
    const state = gameStateFactory.withPlayers(
      { id: 0, life: 15 }, { id: 1, life: 15 },
      { id: 2, life: 100, has_no_life_total: true, library: [101, 102, 103] },
      { id: 3, life: 20 },
    ).build({ derived: {
      shared_life: [{ members: [0, 1], current: 30, starting: 30 }],
      life_magnitude: { 0: "Unbounded", 1: "Unbounded" },
    } });
    useGameStore.setState({ gameState: state });
    render(<><AnimationOverlay containerRef={containerRef} />
      {[0, 1, 2, 3].map((id) => <div key={id} data-testid={`plate-${id}`}><LifeTotal playerId={id} hideLabel /></div>)}
    </>);
    playSteps(normalizeEvents([{ type: "LifeChanged", data: { player_id: 0, amount: 3, new_total: 33 } }]));
    act(() => { vi.advanceTimersByTime(1000); });
    expect(screen.getByTestId("plate-0").textContent).toBe("∞");
    expect(screen.getByTestId("plate-1").textContent).toBe("∞");
    expect(screen.getByTestId("plate-2").textContent).toBe("3CARDS");
    expect(screen.getByTestId("plate-3").textContent).toBe("20");
    act(() => useGameStore.setState({
      gameState: { ...state, derived: { shared_life: [{ members: [0, 1], current: 33, starting: 30 }] } },
      engineCommitEpoch: 2,
    }));
    expect(screen.getByTestId("plate-0").textContent).toBe("33");
    expect(screen.getByTestId("plate-1").textContent).toBe("33");
    expect(screen.getByTestId("plate-2").textContent).toBe("3CARDS");
  });
});
