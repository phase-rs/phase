import { act, cleanup, render, screen } from "@testing-library/react";
import type { CSSProperties, ReactNode } from "react";
import type * as FramerMotion from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject } from "../../../adapter/types.ts";
import { COMBAT_STRIKE_BANDS } from "../../../animation/combatStrike.ts";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS, lifeChangeImpactDelayMs, type StepEffect } from "../../../animation/types.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { LifeTotal } from "../LifeTotal.tsx";

interface LifeMotion {
  children?: ReactNode;
  initial?: unknown;
  transition?: { duration: number };
  style?: CSSProperties;
  className?: string;
  title?: string;
  "aria-label"?: string;
}

const motionState = vi.hoisted(() => ({ reduced: false, totals: [] as LifeMotion[] }));
const reducedMotionListeners = new Set<(event: MediaQueryListEvent) => void>();

vi.mock("../../animation/ParticleCanvas.tsx", () => ({ ParticleCanvas: () => null }));

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof FramerMotion>();
  // This hoisted factory runs before the file's React imports initialize.
  const { createElement } = await import("react");
  function MotionSpan({ children, initial, transition, ...props }: LifeMotion) {
    motionState.totals.push({ initial, transition });
    return createElement("span", props, children);
  }
  return { ...actual, motion: { div: actual.motion.div, span: MotionSpan } };
});

const preferences = usePreferencesStore.getState();

beforeEach(() => {
  vi.useFakeTimers();
  motionState.reduced = false;
  motionState.totals.length = 0;
  reducedMotionListeners.clear();
  vi.stubGlobal("matchMedia", (query: string) => ({
    media: query,
    get matches() {
      return query === "(prefers-reduced-motion: reduce)" && motionState.reduced;
    },
    addEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => reducedMotionListeners.add(listener),
    removeEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => reducedMotionListeners.delete(listener),
    addListener: (listener: (event: MediaQueryListEvent) => void) => reducedMotionListeners.add(listener),
    removeListener: (listener: (event: MediaQueryListEvent) => void) => reducedMotionListeners.delete(listener),
  }));
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  useGameStore.setState({ gameState: buildGameState() });
  useAnimationStore.setState({ activeStep: null, pace: null, displayedLife: null });
  usePreferencesStore.setState({
    animationSpeedMultiplier: 1,
    pacingMultipliers: { ...preferences.pacingMultipliers, effects: 1 },
    cardAnimationStyle: "classic",
    vfxQuality: "full",
  });
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  usePreferencesStore.setState(preferences);
  vi.clearAllTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function lifeChange() {
  act(() => useAnimationStore.setState({
    activeStep: {
      duration: 300,
      snapshotSeq: 1,
      effects: [{ event: { type: "LifeChanged", data: { player_id: 0, amount: -3 } }, duration: 300 }],
    },
  }));
}

function delayedDamage() {
  const lifeEffect: StepEffect = {
    event: { type: "LifeChanged", data: { player_id: 0, amount: -3 } },
    duration: 500,
  };
  const effects: StepEffect[] = [
    {
      event: {
        type: "DamageDealt",
        data: { source_id: 1, target: { Player: 0 }, amount: 3, is_combat: true },
      },
      duration: 500,
    },
    lifeEffect,
  ];
  const impactDelay = lifeChangeImpactDelayMs(lifeEffect, effects, 0);
  expect(impactDelay).toBeGreaterThan(0);
  act(() => useAnimationStore.setState({
    pace: 1,
    activeStep: { effects, duration: 500, snapshotSeq: 1 },
  }));
  return impactDelay;
}

// A missing total fails as an assertion, not a lookup error.
function lifeTotal(shown = "20") {
  const total = screen.queryByText(shown);
  expect(total).not.toBeNull();
  return total!;
}

function playCombatBatch(
  objects: GameObject[],
  events: GameEvent[],
  newLife: number,
  source: "rendered" | "missing" = "rendered",
  { frameMs = 1, spectator = false } = {},
) {
  // Keep the DOM slam's frame clock separate from the step timeout clock.
  vi.spyOn(performance, "now").mockImplementation(() => Date.now());
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) =>
    window.setTimeout(() => callback(performance.now()), frameMs));
  vi.stubGlobal("cancelAnimationFrame", (id: number) => window.clearTimeout(id));
  const before = gameStateFactory.withPlayers(
    0, 1, ...(spectator ? [{ id: 2, life: 23 }] : []),
  ).build({ objects: buildObjectMap(...objects) });
  const after = { ...before, players: before.players.map(
    (player) => player.id === 0 ? { ...player, life: newLife } : player,
  ) };
  useGameStore.setState({ gameState: before });
  const steps = normalizeEvents(events, {
    preEventState: before,
    pacingMultipliers: usePreferencesStore.getState().pacingMultipliers,
  });
  render(<>
    {source === "rendered" && objects.map((object) =>
      <div key={object.id} data-object-id={object.id} data-testid={`strike-${object.id}`} />,
    )}
    <AnimationOverlay containerRef={{ current: null }} />
    <LifeTotal playerId={0} />
    {spectator && <LifeTotal playerId={2} />}
  </>);
  let playback!: Promise<void>;
  act(() => { playback = director.play({ steps, snapshotSeq: 1, state: after }); });
  expect(useAnimationStore.getState().pace).toBe(1);
  return { steps, playback };
}

function playCombatHit(source: "rendered" | "missing" = "missing", frameMs = 1) {
  // Phantom Monster is a 3/3 Illusion with printed text "Flying".
  const attacker = gameObjectFactory.withId(11).named("Phantom Monster")
    .creature(3, 3).ownedBy(1).params({
      keywords: ["Flying"],
      base_keywords: ["Flying"],
      card_types: { subtypes: ["Illusion"] },
    }).build();
  // deal_damage.rs applies the life loss (life.rs) before emitting the hit.
  const events: GameEvent[] = [
    { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: 17 } },
    { type: "DamageDealt", data: { source_id: 11, target: { Player: 0 }, amount: 3, is_combat: true } },
    { type: "CombatDamageDealtToPlayer", data: { player_id: 0, source_amounts: [[11, 3]], total_damage: 3 } },
  ];
  return {
    ...playCombatBatch([attacker], events, 17, source, { frameMs }),
    impactDelay: COMBAT_STRIKE_BANDS.medium.flightMs,
  };
}

describe("LifeTotal effects pacing", () => {
  describe("normalized combat hit attribution", () => {
    it.each(["infect first", "ordinary first"] as const)(
      "keeps Glistener Elf's poison hit free of Phantom Monster's life cue with %s",
      async (order) => {
        // Glistener Elf (1/1): "Infect (This creature deals damage to creatures
        // in the form of -1/-1 counters and to players in the form of poison counters.)"
        // Phantom Monster (3/3): "Flying".
        const elf = gameObjectFactory.withId(12).named("Glistener Elf")
          .creature(1, 1).ownedBy(1).params({ keywords: ["Infect"], base_keywords: ["Infect"] }).build();
        const monster = gameObjectFactory.withId(11).named("Phantom Monster")
          .creature(3, 3).ownedBy(1).params({ keywords: ["Flying"], base_keywords: ["Flying"] }).build();
        const infect: GameEvent[] = [
          { type: "PlayerCounterChanged", data: { player: 0, counter_kind: "Poison", delta: 1 } },
          { type: "DamageDealt", data: { source_id: 12, target: { Player: 0 }, amount: 1, is_combat: true } },
        ];
        const ordinary: GameEvent[] = [
          { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: 17 } },
          { type: "DamageDealt", data: { source_id: 11, target: { Player: 0 }, amount: 3, is_combat: true } },
        ];
        const attackers = order === "infect first" ? [elf, monster] : [monster, elf];
        const events: GameEvent[] = [
          ...(order === "infect first" ? [...infect, ...ordinary] : [...ordinary, ...infect]),
          { type: "CombatDamageDealtToPlayer", data: {
            player_id: 0, source_amounts: attackers.map((card) => [card.id, card.power!]), total_damage: 4,
          } },
        ];
        const { playback } = playCombatBatch(attackers, events, 17);
        let shownLife = "20";
        for (const attacker of attackers) {
          const isInfect = attacker.id === elf.id;
          const flight = isInfect ? COMBAT_STRIKE_BANDS.light.flightMs : COMBAT_STRIKE_BANDS.medium.flightMs;
          const duration = useAnimationStore.getState().activeStep!.duration;
          expect(lifeTotal(shownLife).classList.contains("bg-red-500/30")).toBe(false);
          expect(screen.queryByText(isInfect ? "-1" : "-3")).toBeNull();
          act(() => vi.advanceTimersByTime(flight - 1));
          expect(screen.queryByText(isInfect ? "-1" : "-3")).toBeNull();
          expect(lifeTotal(shownLife).classList.contains("bg-red-500/30")).toBe(false);
          act(() => vi.advanceTimersByTime(1));
          expect(screen.queryByText(isInfect ? "-1" : "-3")).not.toBeNull();
          if (!isInfect) shownLife = "17";
          expect(lifeTotal(shownLife).classList.contains("bg-red-500/30")).toBe(!isInfect);
          expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
          act(() => vi.advanceTimersByTime(duration - flight));
        }
        await playback;
      },
    );

    it("lands Bilious Skulldweller's life cue with its hit through Vorinclex's counter replacement", async () => {
      // Bilious Skulldweller (1/1): "Deathtouch" and
      // "Toxic 1 (Players dealt combat damage by this creature also get a poison counter.)"
      // Vorinclex, Monstrous Raider: "If you would put one or more counters on a
      // permanent or player, put twice that many of each of those kinds of counters
      // on that permanent or player instead."
      const skulldweller = gameObjectFactory.withId(13).named("Bilious Skulldweller")
        .creature(1, 1).ownedBy(1).build();
      const vorinclex = gameObjectFactory.withId(14).named("Vorinclex, Monstrous Raider")
        .creature(6, 6).ownedBy(1).build();
      const events: GameEvent[] = [
        { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: 19 } },
        { type: "ReplacementApplied", data: { source_id: 14, event_type: "AddCounter" } },
        { type: "PlayerCounterChanged", data: { player: 0, counter_kind: "Poison", delta: 2 } },
        { type: "DamageDealt", data: { source_id: 13, target: { Player: 0 }, amount: 1, is_combat: true } },
        { type: "CombatDamageDealtToPlayer", data: { player_id: 0, source_amounts: [[13, 1]], total_damage: 1 } },
      ];
      const { playback } = playCombatBatch([skulldweller, vorinclex], events, 19);
      const duration = useAnimationStore.getState().activeStep!.duration;
      expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
      expect(screen.queryByText("-1")).toBeNull();
      act(() => vi.advanceTimersByTime(COMBAT_STRIKE_BANDS.light.flightMs - 1));
      expect(screen.queryByText("19")).toBeNull();
      expect(screen.queryByText("-1")).toBeNull();
      expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
      act(() => vi.advanceTimersByTime(1));
      expect(screen.queryByText("-1")).not.toBeNull();
      expect(screen.getByText("19").classList.contains("bg-red-500/30")).toBe(true);
      expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
      act(() => vi.advanceTimersByTime(duration - COMBAT_STRIKE_BANDS.light.flightMs));
      await playback;
    });

    it("holds a three-seat toxic flurry's life loss until contact through Vorinclex's replacement", async () => {
      // Secure the Wastes creates 1/1 Warrior tokens. Skulldweller hits last,
      // with its Toxic 1 placement doubled by the attacker's Vorinclex.
      const warriors = Array.from({ length: 11 }, (_, i) =>
        gameObjectFactory.withId(i + 20).named("Warrior").creature(1, 1).ownedBy(1).build(),
      );
      const skulldweller = gameObjectFactory.withId(13).named("Bilious Skulldweller")
        .creature(1, 1).ownedBy(1).build();
      const vorinclex = gameObjectFactory.withId(14).named("Vorinclex, Monstrous Raider")
        .creature(6, 6).ownedBy(1).build();
      const attackers = [...warriors, skulldweller];
      const events = attackers.flatMap((card, index): GameEvent[] => [
        { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: 19 - index } },
        ...(card === skulldweller ? [
          { type: "ReplacementApplied", data: { source_id: vorinclex.id, event_type: "AddCounter" } },
          { type: "PlayerCounterChanged", data: { player: 0, counter_kind: "Poison", delta: 2 } },
        ] as const : []),
        { type: "DamageDealt", data: { source_id: card.id, target: { Player: 0 }, amount: 1, is_combat: true } },
      ]);
      events.push({ type: "CombatDamageDealtToPlayer", data: {
        player_id: 0, source_amounts: attackers.map(({ id }) => [id, 1]), total_damage: 12,
      } });

      const { playback } = playCombatBatch([...attackers, vorinclex], events, 8, "rendered", { spectator: true });
      const impact = GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS;
      act(() => vi.advanceTimersByTime(impact - 1));
      expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
      expect(lifeTotal("23").classList.contains("bg-red-500/30")).toBe(false);
      expect(screen.queryByText("8")).toBeNull();
      expect(screen.queryByText("-12")).toBeNull();
      act(() => vi.advanceTimersByTime(1));
      expect(lifeTotal("8").classList.contains("bg-red-500/30")).toBe(true);
      expect(lifeTotal("23").classList.contains("bg-red-500/30")).toBe(false);
      expect(screen.getByText("-12")).toBeInTheDocument();
      await act(async () => { await vi.runOnlyPendingTimersAsync(); });
      await playback;
    });
  });

  describe("slam whose contact outlasts its step", () => {
    it("lands the first hit's number, total and flash together after the Director moves on", async () => {
      usePreferencesStore.setState({
        vfxQuality: "full",
        pacingMultipliers: { ...preferences.pacingMultipliers, effects: 1, combat: 0.1 },
      });
      // Phantom Monster (3/3): "Flying". Two of them attack unblocked.
      const monsters = [11, 13].map((id) => gameObjectFactory.withId(id).named("Phantom Monster")
        .creature(3, 3).ownedBy(1).params({
          keywords: ["Flying"], base_keywords: ["Flying"], card_types: { subtypes: ["Illusion"] },
        }).build());
      const events: GameEvent[] = [
        { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: 17 } },
        { type: "DamageDealt", data: { source_id: 11, target: { Player: 0 }, amount: 3, is_combat: true } },
        { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: 14 } },
        { type: "DamageDealt", data: { source_id: 13, target: { Player: 0 }, amount: 3, is_combat: true } },
        { type: "CombatDamageDealtToPlayer", data: {
          player_id: 0, source_amounts: [[11, 3], [13, 3]], total_damage: 6,
        } },
      ];
      // A slow frame: the first slam's contact frame (600 ms) comes after its
      // 510 ms step, once the Director has started the second hit.
      const frameMs = 600;
      const { steps, playback } = playCombatBatch(monsters, events, 14, "rendered", { frameMs });
      expect(steps).toHaveLength(2);
      const firstStep = useAnimationStore.getState().activeStep!;
      expect(firstStep.duration).toBeLessThan(frameMs);
      expect(COMBAT_STRIKE_BANDS.medium.flightMs).toBeLessThan(firstStep.duration);
      act(() => vi.advanceTimersByTime(frameMs - 1));
      expect(useAnimationStore.getState().activeStep).not.toBe(firstStep);
      expect(screen.queryByText("-3")).toBeNull();
      expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
      act(() => vi.advanceTimersByTime(1));
      expect(screen.queryByText("-3")).not.toBeNull();
      expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(true);
      expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
      act(() => vi.advanceTimersByTime(5000));
      await playback;
    });
  });

  describe("slam that ends without contact", () => {
    it("lands the total and flash when the swing would end if its card unmounts mid-flight", async () => {
      usePreferencesStore.setState({ vfxQuality: "full" });
      const { impactDelay, playback } = playCombatHit("rendered", 16);
      const swingEnd = impactDelay + COMBAT_STRIKE_BANDS.medium.returnMs;
      const duration = useAnimationStore.getState().activeStep!.duration;
      expect(swingEnd).toBeLessThan(duration);
      act(() => vi.advanceTimersByTime(impactDelay / 2));
      expect(screen.getByTestId("strike-11").style.translate).not.toBe("");
      // The attacker's card leaves the page (a view switch) before contact.
      const strike = screen.getByTestId("strike-11");
      const row = strike.parentNode!;
      act(() => strike.remove());
      try {
        act(() => vi.advanceTimersByTime(swingEnd - impactDelay / 2 - 1));
        expect(screen.queryByText("17")).toBeNull();
        act(() => vi.advanceTimersByTime(1));
        expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(true);
        expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
        act(() => vi.advanceTimersByTime(duration));
        await playback;
      } finally {
        row.appendChild(strike); // React unmounts the node it rendered, even after a failure.
      }
    });
  });

  describe("non-combat hit feedback", () => {
    it.each([0, 0.1])("keeps Prodigal Pyromancer's hit sound with Minimal VFX at combat pacing %s", async (combat) => {
      usePreferencesStore.setState({
        vfxQuality: "minimal",
        pacingMultipliers: { ...preferences.pacingMultipliers, effects: 1, combat },
      });
      const playSfx = vi.spyOn(audioManager, "playSfx");
      // Prodigal Pyromancer (1/1): "{T}: This creature deals 1 damage to any target."
      const pyromancer = gameObjectFactory.withId(15).named("Prodigal Pyromancer")
        .creature(1, 1).ownedBy(1).build();
      const events: GameEvent[] = [
        { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: 19 } },
        { type: "DamageDealt", data: { source_id: 15, target: { Player: 0 }, amount: 1, is_combat: false } },
      ];
      const { playback } = playCombatBatch([pyromancer], events, 19);
      const damageSounds = () => playSfx.mock.calls.filter(([sound]) => sound === "DamageDealt");
      expect(damageSounds()).toHaveLength(0);
      act(() => vi.advanceTimersByTime(useAnimationStore.getState().activeStep!.duration));
      expect(damageSounds()).toHaveLength(1);
      await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
      await playback;
      expect(damageSounds()).toHaveLength(1);
    });

    it("shows Prodigal Pyromancer's hit with Minimal VFX as its step begins at normal combat pacing", async () => {
      usePreferencesStore.setState({
        vfxQuality: "minimal",
        pacingMultipliers: { ...preferences.pacingMultipliers, effects: 1, combat: 1 },
      });
      // Prodigal Pyromancer (1/1): "{T}: This creature deals 1 damage to any target."
      const pyromancer = gameObjectFactory.withId(15).named("Prodigal Pyromancer")
        .creature(1, 1).ownedBy(1).build();
      const events: GameEvent[] = [
        { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: 19 } },
        { type: "DamageDealt", data: { source_id: 15, target: { Player: 0 }, amount: 1, is_combat: false } },
      ];
      let hitStepAt: number | undefined;
      const unsubscribe = useAnimationStore.subscribe(({ activeStep }) => {
        if (hitStepAt === undefined
            && activeStep?.effects.some(({ event }) => event.type === "DamageDealt")) {
          hitStepAt = Date.now();
        }
      });
      const soundAt: number[] = [];
      vi.spyOn(audioManager, "playSfx").mockImplementation((sound) => {
        if (sound === "DamageDealt") soundAt.push(Date.now());
      });
      const { steps, playback } = playCombatBatch([pyromancer], events, 19);
      // The engine reports the loss first; a non-combat hit is not paired with it.
      expect(steps.map((step) => step.effects.map(({ event }) => event.type)))
        .toEqual([["LifeChanged"], ["DamageDealt"]]);
      await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
      await playback;
      unsubscribe();
      expect(hitStepAt).toBeDefined();
      expect(soundAt).toEqual([hitStepAt]);
    });
  });

  describe("visible combat hit timing", () => {
    it.each([
      { name: "Minimal VFX", quality: "minimal", source: "rendered", startsAtZero: false },
      { name: "a rendered slam", quality: "full", source: "rendered", startsAtZero: false },
      { name: "no source card", quality: "full", source: "missing", startsAtZero: false },
      { name: "Minimal VFX, Effects from 0", quality: "minimal", source: "rendered", startsAtZero: true },
      { name: "a rendered slam, Effects from 0", quality: "full", source: "rendered", startsAtZero: true },
    ] as const)("lands number, total and flash together with $name", async ({ quality, source, startsAtZero }) => {
      usePreferencesStore.setState({
        vfxQuality: quality,
        pacingMultipliers: { ...preferences.pacingMultipliers, effects: startsAtZero ? 0 : 1 },
      });
      const renderedSlam = quality === "full" && source === "rendered";
      const frameMs = renderedSlam ? 16 : 1;
      const { impactDelay, playback } = playCombatHit(source, frameMs);
      const contact = Math.ceil(impactDelay / frameMs) * frameMs;
      const duration = useAnimationStore.getState().activeStep!.duration;
      expect(screen.queryByText("-3")).toBeNull();
      expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
      act(() => vi.advanceTimersByTime(impactDelay / 2));
      if (renderedSlam) {
        // Prove this is the real slam, not the no-element fallback fixture.
        expect(screen.getByTestId("strike-11").style.translate).not.toBe("");
      } else if (source === "rendered") {
        expect(screen.getByTestId("strike-11").style.translate).toBe("");
      }
      if (startsAtZero) {
        act(() => usePreferencesStore.setState({
          pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
        }));
      }
      act(() => vi.advanceTimersByTime(impactDelay / 2 - 1));
      expect(screen.queryByText("-3")).toBeNull();
      expect(screen.queryByText("17")).toBeNull();
      expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
      act(() => vi.advanceTimersByTime(1));
      if (renderedSlam) {
        // Nominal deadline 360 ms falls between frames 352 and 368.
        expect(screen.queryByText("-3")).toBeNull();
        expect(screen.queryByText("17")).toBeNull();
        expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
        act(() => vi.advanceTimersByTime(contact - impactDelay));
      }
      expect(screen.queryByText("-3")).not.toBeNull();
      expect(screen.getByText("17").classList.contains("bg-red-500/30")).toBe(true);
      expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
      const flashMs = startsAtZero ? 800 : 400;
      act(() => vi.advanceTimersByTime(flashMs - 1));
      expect(screen.getByText("17").classList.contains("bg-red-500/30")).toBe(true);
      act(() => vi.advanceTimersByTime(1));
      expect(screen.getByText("17").classList.contains("bg-transparent")).toBe(true);
      act(() => vi.advanceTimersByTime(Math.max(0, duration - contact - flashMs)));
      await playback;
    });
  });

  it.each([
    { name: "normal", speed: 1, effects: 1, reduced: false, duration: 0.2, colorMs: 400 },
    { name: "slow effects", speed: 1, effects: 2, reduced: false, duration: 0.4, colorMs: 800 },
    { name: "fast effects", speed: 1, effects: 0.5, reduced: false, duration: 0.1, colorMs: 200 },
    { name: "combined global and effects speed", speed: 2, effects: 1.5, reduced: false, duration: 0.6, colorMs: 1200 },
    { name: "instant effects", speed: 1, effects: 0, reduced: false, duration: 0, colorMs: 0 },
    { name: "instant global speed", speed: 0, effects: 2, reduced: false, duration: 0, colorMs: 0 },
    // Reduced motion drops the pop; the colour change is not motion and keeps its pace.
    { name: "reduced motion", speed: 2, effects: 2, reduced: true, duration: 0, colorMs: 1600 },
  ])("uses $name for the number pop and color transition", ({ speed, effects, reduced, duration, colorMs }) => {
    usePreferencesStore.setState({
      animationSpeedMultiplier: speed,
      pacingMultipliers: { ...preferences.pacingMultipliers, effects },
    });
    motionState.reduced = reduced;
    render(<LifeTotal playerId={0} />);

    const total = motionState.totals.at(-1);
    expect(total?.transition?.duration).toBeCloseTo(duration, 8);
    expect(lifeTotal().style.transitionDuration).toBe(`${colorMs}ms`);
    expect(total?.initial).toEqual(duration === 0 ? false : { scale: 1.3 });
  });

  it("uses the Director's applied pace rather than applying global speed twice", () => {
    usePreferencesStore.setState({
      animationSpeedMultiplier: 2,
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    });
    useAnimationStore.setState({ pace: 0.5 });
    render(<LifeTotal playerId={0} />);

    expect(motionState.totals.at(-1)?.transition?.duration).toBeCloseTo(0.2, 8);
    expect(lifeTotal().style.transitionDuration).toBe("400ms");
  });

  it("keeps a slow life-change flash for its scaled duration", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 } });
    render(<LifeTotal playerId={0} />);
    lifeChange();
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);

    act(() => vi.advanceTimersByTime(401));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
    act(() => vi.advanceTimersByTime(399));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it.each(["instant effects", "instant global speed"])("does not flash with %s", (setting) => {
    usePreferencesStore.setState({
      animationSpeedMultiplier: setting === "instant global speed" ? 0 : 1,
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: setting === "instant effects" ? 0 : 1 },
    });
    render(<LifeTotal playerId={0} />);
    lifeChange();

    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
  });

  it("keeps a running flash on its schedule when the effects slider moves", () => {
    render(<LifeTotal playerId={0} />);
    lifeChange();
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);

    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    act(() => vi.advanceTimersByTime(401));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it("starts a delayed damage flash at the original impact after Effects rises from zero and keeps it for 800 ms", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 } });
    render(<LifeTotal playerId={0} />);
    const impactDelay = delayedDamage();

    act(() => vi.advanceTimersByTime(impactDelay / 2));
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    act(() => vi.advanceTimersByTime(impactDelay / 2 - 1));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    act(() => vi.advanceTimersByTime(1));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);

    act(() => vi.advanceTimersByTime(799));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
    act(() => vi.advanceTimersByTime(1));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it("does not flash for delayed damage when Effects is zero at impact, even if enabled immediately afterwards", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 } });
    render(<LifeTotal playerId={0} />);
    const impactDelay = delayedDamage();

    act(() => vi.advanceTimersByTime(impactDelay - 1));
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 },
    }));
    act(() => vi.advanceTimersByTime(1));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    act(() => vi.advanceTimersByTime(800));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it("lands the normalized combat total and flash together after Effects rises from zero, for 800 ms at Director pace 1", async () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 } });
    const { impactDelay, playback } = playCombatHit();

    act(() => vi.advanceTimersByTime(impactDelay / 2));
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    act(() => vi.advanceTimersByTime(impactDelay / 2 - 1));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    expect(screen.queryByText("17")).toBeNull();
    act(() => vi.advanceTimersByTime(1));
    const total = screen.getByText("17");
    expect(total.classList.contains("bg-red-500/30")).toBe(true);
    expect(useGameStore.getState().gameState?.players[0].life).toBe(20);

    act(() => vi.advanceTimersByTime(799));
    expect(total.classList.contains("bg-red-500/30")).toBe(true);
    act(() => vi.advanceTimersByTime(1));
    expect(total.classList.contains("bg-transparent")).toBe(true);
    act(() => vi.advanceTimersByTime(useAnimationStore.getState().activeStep?.duration ?? 0));
    await playback;
  });

  it("lands the normalized combat total without a flash when Effects is zero at contact", async () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 } });
    const { impactDelay, playback } = playCombatHit();
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);

    act(() => vi.advanceTimersByTime(impactDelay - 1));
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 },
    }));
    expect(screen.queryByText("17")).toBeNull();
    act(() => vi.advanceTimersByTime(1));
    const total = screen.getByText("17");
    expect(total.classList.contains("bg-transparent")).toBe(true);
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    expect(total.classList.contains("bg-red-500/30")).toBe(false);
    act(() => vi.advanceTimersByTime(800));
    expect(total.classList.contains("bg-transparent")).toBe(true);
    act(() => vi.advanceTimersByTime(useAnimationStore.getState().activeStep?.duration ?? 0));
    await playback;
  });

  it("drops the next number pop but keeps its colour cue when reduced motion is enabled while mounted", () => {
    render(<LifeTotal playerId={0} />);
    expect(motionState.totals.at(-1)?.initial).toEqual({ scale: 1.3 });
    expect(motionState.totals.at(-1)?.transition?.duration).toBe(0.2);

    act(() => {
      motionState.reduced = true;
      for (const listener of reducedMotionListeners) listener({ matches: true } as MediaQueryListEvent);
    });
    act(() => useAnimationStore.getState().enqueueSteps([{
      duration: 300,
      effects: [{ event: { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: 17 } }, duration: 300 }],
    }], 1));
    act(() => useAnimationStore.getState().recordDisplayedLife(
      [0], 17, useGameStore.getState().engineCommitEpoch, 0, 1,
    ));

    expect(screen.getByText("17").classList.contains("bg-red-500/30")).toBe(true);
    expect(motionState.totals.at(-1)?.initial).toBe(false);
    expect(motionState.totals.at(-1)?.transition?.duration).toBe(0);
  });

  it("leaves no flash timer behind after unmount", () => {
    const { unmount } = render(<LifeTotal playerId={0} />);
    const before = vi.getTimerCount();
    lifeChange();
    expect(vi.getTimerCount()).toBe(before + 1);
    unmount();
    expect(vi.getTimerCount()).toBe(before);
  });

  it("still flashes the life change under reduced motion", () => {
    motionState.reduced = true;
    render(<LifeTotal playerId={0} />);
    lifeChange();

    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
  });
});
