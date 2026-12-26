import { act, cleanup, render, screen } from "@testing-library/react";
import { StrictMode, useEffect, type CSSProperties, type ReactNode } from "react";
import type * as FramerMotion from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject } from "../../../adapter/types.ts";
import { COMBAT_STRIKE_BANDS } from "../../../animation/combatStrike.ts";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { StepLandings, stepLandings } from "../../../animation/stepLandings.ts";
import { GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS, type StepEffect } from "../../../animation/types.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { OpponentSeatHeader } from "../../board/OpponentSeatHeader.tsx";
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

/** A standalone life change, reported as shown the way the overlay reports it. */
function lifeChange() {
  const effects: StepEffect[] = [
    { event: { type: "LifeChanged", data: { player_id: 0, amount: -3 } }, duration: 300 },
  ];
  act(() => useAnimationStore.setState({ activeStep: { duration: 300, snapshotSeq: 1, effects } }));
  act(() => stepLandings(effects).presentLife(effects[0], () => {}));
}

/** A hit that has not landed yet: `land` reports its contact as a slam does. */
function delayedDamage() {
  const effects: StepEffect[] = [
    { event: { type: "LifeChanged", data: { player_id: 0, amount: -3, damage_source: 1 } }, duration: 500 },
    {
      event: {
        type: "DamageDealt",
        data: { source_id: 1, target: { Player: 0 }, amount: 3, is_combat: true },
      },
      duration: 500,
    },
  ];
  act(() => useAnimationStore.setState({
    pace: 1,
    activeStep: { effects, duration: 500, snapshotSeq: 1 },
  }));
  const landings = stepLandings(effects);
  landings.presentLife(effects[0], () => {});
  return landings.registerHit(effects[1], () => {});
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
  { frameMs = 1, spectator = false, clipped = false } = {},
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
    {source === "rendered" && <div data-battlefield-clip={clipped ? "" : undefined}>{objects.map((object) =>
      <div
        key={object.id}
        data-object-id={object.id}
        data-permanent-card={object.id}
        data-testid={`strike-${object.id}`}
        ref={(card) => {
          if (!card) return;
          Object.defineProperty(card, "offsetWidth", { configurable: true, value: 63 });
          card.getBoundingClientRect = () => new DOMRect(40, 100, 63, 88);
        }}
      />,
    )}</div>}
    <AnimationOverlay containerRef={{ current: null }} />
    <LifeTotal playerId={0} />
    {spectator && <LifeTotal playerId={2} />}
  </>);
  let playback!: Promise<void>;
  act(() => { playback = director.play({ steps, snapshotSeq: 1, state: after }); });
  expect(useAnimationStore.getState().pace).toBe(1);
  return { steps, playback };
}

function playCombatHit(source: "rendered" | "missing" = "rendered", frameMs = 1) {
  // Phantom Monster is a 3/3 Illusion with printed text "Flying".
  const attacker = gameObjectFactory.withId(11).named("Phantom Monster")
    .creature(3, 3).ownedBy(1).params({
      keywords: ["Flying"],
      base_keywords: ["Flying"],
      card_types: { subtypes: ["Illusion"] },
    }).build();
  // deal_damage.rs applies the life loss (life.rs) before emitting the hit.
  const events: GameEvent[] = [
    { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: { total: 17 }, damage_source: 11 } },
    { type: "DamageDealt", data: { source_id: 11, target: { Player: 0 }, amount: 3, is_combat: true } },
    { type: "CombatDamageDealtToPlayer", data: { player_id: 0, source_amounts: [[11, 3]], total_damage: 3 } },
  ];
  return {
    ...playCombatBatch([attacker], events, 17, source, { frameMs }),
    impactDelay: COMBAT_STRIKE_BANDS.medium.flightMs,
  };
}

/** Two unblocked Phantom Monsters (3/3, "Flying") hit the local seat, 20 to 14. */
function playTwoMonsters(frameMs: number) {
  const monsters = [11, 13].map((id) => gameObjectFactory.withId(id).named("Phantom Monster")
    .creature(3, 3).ownedBy(1).params({
      keywords: ["Flying"], base_keywords: ["Flying"], card_types: { subtypes: ["Illusion"] },
    }).build());
  const events: GameEvent[] = [
    { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: { total: 17 }, damage_source: 11 } },
    { type: "DamageDealt", data: { source_id: 11, target: { Player: 0 }, amount: 3, is_combat: true } },
    { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: { total: 14 }, damage_source: 13 } },
    { type: "DamageDealt", data: { source_id: 13, target: { Player: 0 }, amount: 3, is_combat: true } },
    { type: "CombatDamageDealtToPlayer", data: {
      player_id: 0, source_amounts: [[11, 3], [13, 3]], total_damage: 6,
    } },
  ];
  return playCombatBatch(monsters, events, 14, "rendered", { frameMs, spectator: true });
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
          { type: "LifeChanged", data: { player_id: 0, amount: -3, new_total: { total: 17 }, damage_source: 11 } },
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
        { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: { total: 19 }, damage_source: 13 } },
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
        { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: { total: 19 - index }, damage_source: card.id } },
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
    it("lands the first hit's number, total and flash together on the late frame", async () => {
      usePreferencesStore.setState({
        vfxQuality: "full",
        pacingMultipliers: { ...preferences.pacingMultipliers, effects: 1, combat: 0.1 },
      });
      // A slow frame: the first slam's contact frame (600 ms) comes after its
      // 510 ms step has elapsed.
      const frameMs = 600;
      const { steps, playback } = playTwoMonsters(frameMs);
      expect(steps).toHaveLength(2);
      const firstStep = useAnimationStore.getState().activeStep!;
      expect(firstStep.duration).toBeLessThan(frameMs);
      expect(COMBAT_STRIKE_BANDS.medium.flightMs).toBeLessThan(firstStep.duration);
      act(() => vi.advanceTimersByTime(frameMs - 1));
      // The Director holds the hit's step until its contact frame.
      expect(useAnimationStore.getState().activeStep).toBe(firstStep);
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
    it("lands a detached first hit's total and flash before the second hit, at combat pacing 0.5", async () => {
      usePreferencesStore.setState({
        vfxQuality: "full",
        pacingMultipliers: { ...preferences.pacingMultipliers, effects: 1, combat: 0.5 },
      });
      const { steps, playback } = playTwoMonsters(16);
      expect(steps).toHaveLength(2);
      const { flightMs, returnMs } = COMBAT_STRIKE_BANDS.medium;
      // The swing outlasts its step, so nothing timed to the swing's end fits inside it.
      expect(flightMs + returnMs).toBeGreaterThan(steps[0].duration);
      act(() => vi.advanceTimersByTime(flightMs / 2));
      const strike = screen.getByTestId("strike-11");
      expect(strike.style.translate).not.toBe("");
      // The focused opponent changes: the attacker's card leaves the page.
      const row = strike.parentNode!;
      act(() => strike.remove());
      try {
        act(() => vi.advanceTimersByTime(16));
        expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(true);
        // On to the second hit's step: its total waits for its own contact.
        const firstStep = useAnimationStore.getState().activeStep!;
        act(() => vi.advanceTimersByTime(firstStep.duration - flightMs / 2 - 16));
        expect(useAnimationStore.getState().activeStep).not.toBe(firstStep);
        expect(screen.queryByText("14")).toBeNull();
        expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(false);
        act(() => vi.advanceTimersByTime(flightMs - 16));
        expect(screen.queryByText("14")).toBeNull();
        act(() => vi.advanceTimersByTime(32));
        expect(lifeTotal("14").classList.contains("bg-red-500/30")).toBe(true);
        expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
        await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
        await playback;
      } finally {
        row.appendChild(strike); // React unmounts the node it rendered, even after a failure.
      }
    });
  });

  // The live board clips its cards, so there a swing moves a lifted copy.
  describe.each([true, false])("a buffed creature's swing at the fastest combat pacing (lifted: %s)", (clipped) => {
    const { flightMs, returnMs } = COMBAT_STRIKE_BANDS.colossal;

    /** A base 3/3 attacking at power 9, run until its only step has ended. */
    async function playToDrain() {
      usePreferencesStore.setState({
        pacingMultipliers: { ...preferences.pacingMultipliers, effects: 1, combat: 0 },
      });
      const attacker = gameObjectFactory.withId(11).creature(3, 3).ownedBy(1).params({ power: 9 }).build();
      const events: GameEvent[] = [
        { type: "LifeChanged", data: { player_id: 0, amount: -9, new_total: { total: 11 }, damage_source: 11 } },
        { type: "DamageDealt", data: { source_id: 11, target: { Player: 0 }, amount: 9, is_combat: true } },
      ];
      const { steps, playback } = playCombatBatch([attacker], events, 11, "rendered", { frameMs: 16, clipped });
      const step = steps[0].duration;
      expect(step).toBeLessThan(flightMs + returnMs);
      await act(async () => { await vi.advanceTimersByTimeAsync(step + 1); });
      await playback;
      expect(useAnimationStore.getState().activeStep).toBeNull();
      const card = document.querySelector<HTMLElement>('[data-permanent-card="11"]')!;
      const copy = document.querySelector<HTMLElement>("[data-card-swing-surface]");
      expect(copy !== null).toBe(clipped);
      expect(card.hasAttribute("data-swing-original")).toBe(clipped);
      const sprite = copy ?? card;
      expect(sprite.style.translate).not.toBe("");
      return { card, sprite, step };
    }

    function expectAtRest(card: HTMLElement) {
      expect(document.querySelector("[data-card-swing-surface]")).toBeNull();
      expect(card.hasAttribute("data-swing-original")).toBe(false);
      expect(card.style.translate).toBe("");
    }

    it("finishes its return after the step has ended", async () => {
      const { card, sprite, step } = await playToDrain();
      await act(async () => { await vi.advanceTimersByTimeAsync(flightMs + returnMs - step - 48); });
      expect(sprite.isConnected).toBe(true);
      expect(sprite.style.translate).not.toBe("");
      await act(async () => { await vi.advanceTimersByTimeAsync(80); });
      expectAtRest(card);
    });

    it("ends at once when the presentation is cleared", async () => {
      const { card } = await playToDrain();
      act(() => useAnimationStore.getState().clearQueue());
      expectAtRest(card);
    });
  });

  describe("a hit cancelled before contact", () => {
    it("releases the readout's subscription when the tab hides, every time", async () => {
      // Count the landings the readout is still waiting on.
      const waiting = new Set<() => void>();
      const whenLife = StepLandings.prototype.whenLife;
      vi.spyOn(StepLandings.prototype, "whenLife").mockImplementation(function (this: StepLandings, effect, listener) {
        const stop = whenLife.call(this, effect, listener);
        const release = () => { waiting.delete(release); stop(); };
        waiting.add(release);
        return release;
      });
      const { steps, playback } = playCombatHit("rendered", 16);
      const hidden = vi.spyOn(document, "hidden", "get");
      const hideBeforeContact = () => {
        act(() => vi.advanceTimersByTime(100));
        expect(waiting.size).toBe(1);
        hidden.mockReturnValue(true);
        act(() => { document.dispatchEvent(new Event("visibilitychange")); });
        expect(useAnimationStore.getState().activeStep).toBeNull();
        expect(waiting.size).toBe(0);
        hidden.mockReturnValue(false);
      };
      hideBeforeContact();
      await playback;
      const before = useGameStore.getState().gameState!;
      let again!: Promise<void>;
      act(() => { again = director.play({ steps, snapshotSeq: 2, state: before }); });
      hideBeforeContact();
      await again;

      // The abandoned hits never show, however long the tab stays open.
      act(() => vi.advanceTimersByTime(20_000));
      expect(lifeTotal("20").classList.contains("bg-red-500/30")).toBe(false);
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
        { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: { total: 19 }, damage_source: 15 } },
        { type: "DamageDealt", data: { source_id: 15, target: { Player: 0 }, amount: 1, is_combat: false } },
      ];
      const { playback } = playCombatBatch([pyromancer], events, 19);
      const damageSounds = () => playSfx.mock.calls.filter(([sound]) => sound === "DamageDealt");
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
        { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: { total: 19 }, damage_source: 15 } },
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
      // The engine reports the loss first; the hit it names takes it into its step.
      expect(steps.map((step) => step.effects.map(({ event }) => event.type)))
        .toEqual([["DamageDealt", "LifeChanged"]]);
      await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
      await playback;
      unsubscribe();
      expect(hitStepAt).toBeDefined();
      expect(soundAt).toEqual([hitStepAt]);
    });
  });

  describe("visible combat hit timing", () => {
    it.each([
      { name: "Effects at 1", startsAtZero: false },
      { name: "Effects rising from 0 to 2", startsAtZero: true },
    ])("lands a rendered slam's number, total and flash on its contact frame with $name", async ({ startsAtZero }) => {
      usePreferencesStore.setState({
        pacingMultipliers: { ...preferences.pacingMultipliers, effects: startsAtZero ? 0 : 1 },
      });
      const frameMs = 16;
      const { impactDelay, playback } = playCombatHit("rendered", frameMs);
      // Nominal deadline 360 ms falls between frames 352 and 368.
      const contact = Math.ceil(impactDelay / frameMs) * frameMs;
      const duration = useAnimationStore.getState().activeStep!.duration;
      act(() => vi.advanceTimersByTime(impactDelay / 2));
      // Prove this is the real slam, not the no-element fallback fixture.
      expect(screen.getByTestId("strike-11").style.translate).not.toBe("");
      if (startsAtZero) {
        act(() => usePreferencesStore.setState({
          pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
        }));
      }
      act(() => vi.advanceTimersByTime(contact - impactDelay / 2 - 1));
      expect(screen.queryByText("-3")).toBeNull();
      expect(screen.queryByText("17")).toBeNull();
      expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
      act(() => vi.advanceTimersByTime(1));
      expect(screen.queryByText("-3")).not.toBeNull();
      expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(true);
      expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
      const flashMs = startsAtZero ? 800 : 400;
      act(() => vi.advanceTimersByTime(flashMs - 1));
      expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(true);
      act(() => vi.advanceTimersByTime(1));
      expect(lifeTotal("17").classList.contains("bg-transparent")).toBe(true);
      act(() => vi.advanceTimersByTime(Math.max(0, duration - contact - flashMs)));
      await playback;
    });

    it.each([
      { name: "Minimal VFX", quality: "minimal", source: "rendered" },
      { name: "no source card", quality: "full", source: "missing" },
    ] as const)("lands an unslammed hit's number, total and flash together with $name", async ({ quality, source }) => {
      usePreferencesStore.setState({ vfxQuality: quality });
      const { playback } = playCombatHit(source);
      expect(screen.queryByText("-3")).not.toBeNull();
      expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(true);
      expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
      act(() => vi.advanceTimersByTime(useAnimationStore.getState().activeStep!.duration));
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

  it("keeps a landed flash's fade at its landing pace when the effects slider moves", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0.5 } });
    render(<LifeTotal playerId={0} />);
    lifeChange();
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    act(() => vi.advanceTimersByTime(201));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
    expect(lifeTotal().style.transitionDuration).toBe("200ms");
  });

  it.each([
    { name: "landed at Effects 0", before: [0] },
    { name: "Effects 0 cut short", before: [2, 0] },
  ])("does not flash a split-seat readout mounted after a hit that $name, and flashes the next hit", async ({ before }) => {
    const setEffects = (effects: number) => act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects },
    }));
    setEffects(before[0]);
    const monsters = [11, 13].map((id) => gameObjectFactory.withId(id).named("Phantom Monster")
      .creature(3, 3).ownedBy(0).params({ keywords: ["Flying"], base_keywords: ["Flying"] }).build());
    const events: GameEvent[] = [
      { type: "LifeChanged", data: { player_id: 1, amount: -3, new_total: { total: 17 }, damage_source: 11 } },
      { type: "DamageDealt", data: { source_id: 11, target: { Player: 1 }, amount: 3, is_combat: true } },
      { type: "LifeChanged", data: { player_id: 1, amount: -3, new_total: { total: 14 }, damage_source: 13 } },
      { type: "DamageDealt", data: { source_id: 13, target: { Player: 1 }, amount: 3, is_combat: true } },
      { type: "CombatDamageDealtToPlayer", data: {
        player_id: 1, source_amounts: [[11, 3], [13, 3]], total_damage: 6,
      } },
    ];
    const { steps, playback } = playCombatBatch(monsters, events, 20, "rendered", { frameMs: 16, spectator: true });
    const firstStep = useAnimationStore.getState().activeStep!;
    const contact = Math.ceil(COMBAT_STRIKE_BANDS.medium.flightMs / 16) * 16;
    act(() => vi.advanceTimersByTime(contact));
    expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(17);

    for (const effects of before.slice(1)) setEffects(effects);
    // Effects goes up and the board goes from Focused to Split during the hit's step.
    setEffects(2);
    render(<OpponentSeatHeader playerId={1} />);
    expect(useAnimationStore.getState().activeStep).toBe(firstStep);
    expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(false);

    // The next hit lands at Effects 2.
    act(() => vi.advanceTimersByTime(steps[0].duration - contact));
    expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(false);
    act(() => vi.advanceTimersByTime(contact + 32));
    expect(lifeTotal("14").classList.contains("bg-red-500/30")).toBe(true);
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    await playback;
  });

  it("does not flash a readout switched to a seat whose change already landed", () => {
    const { rerender } = render(<LifeTotal playerId={1} />);
    lifeChange();
    rerender(<LifeTotal playerId={0} />);
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    lifeChange();
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
  });

  it.each([
    { name: "running flash", wait: 0, background: "bg-red-500/30" },
    { name: "fading flash", wait: 401, background: "bg-transparent" },
  ])("leaves a seat's $name behind when the readout switches seats", ({ wait, background }) => {
    const { rerender } = render(<LifeTotal playerId={0} />);
    lifeChange();
    act(() => vi.advanceTimersByTime(wait));
    expect(lifeTotal().classList.contains(background)).toBe(true);
    expect(lifeTotal().style.transitionProperty).toBe("");
    rerender(<LifeTotal playerId={1} />);
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
    // A shorter duration would not stop a fade already running.
    expect(lifeTotal().style.transitionProperty).toBe("none");
    rerender(<LifeTotal playerId={0} />);
    lifeChange();
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
    expect(lifeTotal().style.transitionProperty).toBe("");
    expect(lifeTotal().style.transitionDuration).toBe("400ms");
  });

  it("cuts a flash already fading out when Effects becomes 0", () => {
    render(<LifeTotal playerId={0} />);
    lifeChange();
    act(() => vi.advanceTimersByTime(401));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
    expect(lifeTotal().style.transitionProperty).toBe("");
    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 },
    }));
    expect(lifeTotal().style.transitionProperty).toBe("none");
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

  it("flashes a hit that lands after Effects rises from zero, for 800 ms", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 } });
    render(<LifeTotal playerId={0} />);
    const land = delayedDamage();

    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 },
    }));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(false);
    act(land);
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);

    act(() => vi.advanceTimersByTime(799));
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
    act(() => vi.advanceTimersByTime(1));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
  });

  it("does not flash for delayed damage when Effects is zero at impact, even if enabled immediately afterwards", () => {
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, effects: 2 } });
    render(<LifeTotal playerId={0} />);
    const land = delayedDamage();

    act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects: 0 },
    }));
    act(land);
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

  it("brings back no old flash when Effects goes 2, 0, 2 around the second contact", async () => {
    const setEffects = (effects: number) => act(() => usePreferencesStore.setState({
      pacingMultipliers: { ...preferences.pacingMultipliers, effects, combat: 0.1 },
    }));
    setEffects(1);
    const { playback } = playTwoMonsters(16);
    setEffects(2); // after the batch is timed, so the second contact falls inside the first flash
    act(() => vi.advanceTimersByTime(Math.ceil(COMBAT_STRIKE_BANDS.medium.flightMs / 16) * 16));
    expect(lifeTotal("17").classList.contains("bg-red-500/30")).toBe(true);

    setEffects(0);
    act(() => vi.advanceTimersByTime(160)); // into the second hit's step, which then presents
    act(() => vi.advanceTimersByTime(440));
    // The second hit landed at Effects 0; the first flash's 800 ms are not up.
    expect(lifeTotal("14").classList.contains("bg-red-500/30")).toBe(false);
    setEffects(2);
    expect(lifeTotal("14").classList.contains("bg-red-500/30")).toBe(false);
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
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
    lifeChange();
    act(() => useAnimationStore.getState().recordDisplayedLife(
      [0], { total: 17 }, useGameStore.getState().engineCommitEpoch, 0, 1,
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

  it("ends the flash of a change that lands as a StrictMode readout mounts", () => {
    const effects: StepEffect[] = [
      { event: { type: "LifeChanged", data: { player_id: 0, amount: -3 } }, duration: 300 },
    ];
    // Presented before the readout subscribes, as the overlay does for a hit with no flight.
    function Presenter() {
      useEffect(() => stepLandings(effects).presentLife(effects[0], () => {}), []);
      return null;
    }
    act(() => useAnimationStore.setState({ activeStep: { duration: 300, snapshotSeq: 1, effects } }));
    const before = vi.getTimerCount();
    const { unmount } = render(<StrictMode><Presenter /><LifeTotal playerId={0} /></StrictMode>);
    expect(lifeTotal().classList.contains("bg-red-500/30")).toBe(true);
    act(() => vi.advanceTimersByTime(401));
    expect(lifeTotal().classList.contains("bg-transparent")).toBe(true);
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
