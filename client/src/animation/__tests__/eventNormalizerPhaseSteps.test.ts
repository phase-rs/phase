import { describe, expect, it } from "vitest";

import type { GameEvent, Phase } from "../../adapter/types";
import { normalizeEvents } from "../eventNormalizer";
import { DEFAULT_DURATION } from "../types";

/** Fixture order follows the engine: a pass emits `PriorityPassed` (priority.rs), the
 *  phase entry emits `PhaseChanged` (turns.rs finish_enter_phase), and the turn boundary
 *  emits `TurnStarted` (begin_next_turn) before the Untap entry's `PhaseChanged`.
 *  `PhaseChangedFor` is only built as a trigger-matching event inside the engine
 *  (triggers.rs) and is never pushed to the event list a client receives; its tests
 *  below are defensive, for the protocol type that exists.
 *
 *  Phase changes carry no presentation: no choreography, overlay or sound reads
 *  them, and the game log is built from the engine's log entries and the raw
 *  events the store keeps, not from animation steps. So they must not cost a
 *  step of mandatory time while a pass walks through the phases. */

const phaseChanged = (phase: Phase): GameEvent => ({ type: "PhaseChanged", data: { phase } });
const phaseChangedFor = (phase: Phase, player: number): GameEvent => ({
  type: "PhaseChangedFor",
  data: { phase, player },
});
const priorityPassed = (player: number): GameEvent => ({ type: "PriorityPassed", data: { player_id: player } });
const turnStarted = (player: number, turn: number): GameEvent => ({
  type: "TurnStarted",
  data: { player_id: player, turn_number: turn },
});

const totalMs = (events: GameEvent[]) =>
  normalizeEvents(events).reduce((sum, step) => sum + step.duration, 0);

/** What a step looks like on the board, without event indices. */
const shape = (events: GameEvent[]) =>
  normalizeEvents(events).map((step) => ({
    types: step.effects.map(({ event }) => event.type),
    duration: step.duration,
  }));

describe("normalizeEvents: phase changes are quiet", () => {
  it("a pass over the turn boundary costs only the turn's own step", () => {
    const events: GameEvent[] = [
      priorityPassed(0),
      phaseChanged("Cleanup"),
      turnStarted(1, 2),
      phaseChanged("Untap"),
      phaseChanged("Upkeep"),
    ];

    const steps = normalizeEvents(events);

    // Before: four steps of DEFAULT_DURATION each (800 ms). After: TurnStarted only.
    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map(({ event }) => event.type)).toEqual(["TurnStarted"]);
    expect(totalMs(events)).toBe(DEFAULT_DURATION);
  });

  it("a pass that stays inside one turn has no mandatory time at all", () => {
    const events: GameEvent[] = [priorityPassed(0), phaseChanged("Draw"), phaseChanged("PreCombatMain")];

    expect(normalizeEvents(events)).toEqual([]);
  });

  it.each([3, 4])("PhaseChangedFor adds no step in a %i-player event list", (players) => {
    const seats = Array.from({ length: players }, (_, seat) => seat);
    const events: GameEvent[] = [
      ...seats.map(priorityPassed),
      ...seats.map((seat) => phaseChangedFor("Upkeep", seat)),
      ...seats.map((seat) => phaseChangedFor("Draw", seat)),
    ];

    expect(normalizeEvents(events)).toEqual([]);
  });

  it.each([2, 3, 4])("a %i-player pass into the next turn keeps exactly the turn step", (players) => {
    const seats = Array.from({ length: players }, (_, seat) => seat);
    const events: GameEvent[] = [
      ...seats.map(priorityPassed),
      phaseChanged("Cleanup"),
      turnStarted(1, 5),
      phaseChanged("Untap"),
      phaseChanged("Upkeep"),
    ];

    expect(shape(events)).toEqual([{ types: ["TurnStarted"], duration: DEFAULT_DURATION }]);
  });

  it("keeps the visible events around a phase change exactly as without it", () => {
    const bolt: GameEvent = { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 10 } };
    const damage: GameEvent = {
      type: "DamageDealt",
      data: { source_id: 10, target: { Player: 1 }, amount: 3, is_combat: false },
    };
    const life: GameEvent = { type: "LifeChanged", data: { player_id: 1, amount: -3 } };
    const visible = [bolt, damage, life];

    const withPhases: GameEvent[] = [
      phaseChanged("BeginCombat"),
      phaseChangedFor("BeginCombat", 0),
      bolt,
      damage,
      life,
      phaseChanged("EndCombat"),
    ];

    expect(shape(withPhases)).toEqual(shape(visible));
    expect(totalMs(withPhases)).toBe(totalMs(visible));
    expect(shape(withPhases).length).toBeGreaterThan(0);
  });
  it("a draw after the turn boundary joins the turn's step instead of waiting behind empty phase steps", () => {
    // A partial fixture that puts a turn start and a draw move in one batch. In an ordinary turn the
    // batch stops at upkeep priority and the draw arrives in a later one.
    const draw: GameEvent = {
      type: "ZoneChanged",
      data: { object_id: 7, from: "Library", to: "Hand" },
    };
    const events: GameEvent[] = [
      turnStarted(1, 2),
      phaseChanged("Untap"),
      phaseChanged("Upkeep"),
      phaseChanged("Draw"),
      draw,
    ];

    // Before: [TurnStarted] [Untap] [Upkeep] [Draw + ZoneChanged]. A ZoneChanged merges into the
    // previous step, which used to be an empty phase step. Now it is the TurnStarted step.
    const steps = shape(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].types).toEqual(["TurnStarted", "ZoneChanged"]);
    expect(totalMs(events)).toBe(steps[0].duration);
  });
});
