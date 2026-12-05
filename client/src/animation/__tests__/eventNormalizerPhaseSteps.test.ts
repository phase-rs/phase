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
  it("a draw after the turn boundary keeps its own step, apart from the turn's", () => {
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

    // Before: [TurnStarted] [Untap] [Upkeep] [Draw + ZoneChanged]. The three empty steps go; the
    // phase boundary still separates the draw from the turn start.
    expect(shape(events).map((step) => step.types)).toEqual([["TurnStarted"], ["ZoneChanged"]]);
  });
});

/** Sphinx Sovereign (6/6 flier): "At the beginning of your end step, you gain 3 life if this
 *  creature is untapped. Otherwise, each opponent loses 3 life." With a standing yield, both
 *  players pass from blocks to the end of the turn and one batch holds the combat damage, the
 *  phase changes and the end-step life loss. The presenter hides a loss next to damage to the
 *  same player in a step (lifeChanged.ts), so the loss must not be folded into the hit's step. */
describe("normalizeEvents: a phase boundary keeps what came before it apart", () => {
  const sphinxHit = (victim: number): GameEvent[] => [
    { type: "DamageDealt", data: { source_id: 10, target: { Player: victim }, amount: 6, is_combat: true } },
    { type: "LifeChanged", data: { player_id: victim, amount: -6 } },
  ];
  const endStepLoss = (victim: number): GameEvent => ({
    type: "LifeChanged",
    data: { player_id: victim, amount: -3 },
  });
  const boundary: GameEvent[] = [phaseChanged("EndCombat"), phaseChanged("PostCombatMain"), phaseChanged("End")];

  it("combat damage, phase changes, then a separate loss for the same player: two steps, no empty one", () => {
    const events = [...sphinxHit(1), ...boundary, endStepLoss(1)];

    const steps = shape(events);

    expect(steps.map((step) => step.types)).toEqual([["DamageDealt", "LifeChanged"], ["LifeChanged"]]);
    expect(steps.every((step) => step.types.length > 0)).toBe(true);
  });

  it("without the phase changes the same loss still merges into the hit (the barrier is the boundary)", () => {
    const events = [...sphinxHit(1), endStepLoss(1)];

    expect(shape(events).map((step) => step.types)).toEqual([["DamageDealt", "LifeChanged", "LifeChanged"]]);
  });

  it.each([2, 3, 4])("%i players: the end-step loss of each opponent gets its own step", (players) => {
    const opponents = Array.from({ length: players - 1 }, (_, seat) => seat + 1);
    const events: GameEvent[] = [
      ...sphinxHit(1),
      ...boundary,
      ...opponents.map(endStepLoss),
    ];

    const steps = shape(events);

    // Each loss follows the boundary; the first opens a step, later ones merge into it (as before).
    expect(steps).toHaveLength(2);
    expect(steps[0].types).toEqual(["DamageDealt", "LifeChanged"]);
    expect(steps[1].types).toEqual(opponents.map(() => "LifeChanged"));
  });

  const gain: GameEvent = { type: "LifeChanged", data: { player_id: 1, amount: 3 } };
  const drawMove: GameEvent = { type: "ZoneChanged", data: { object_id: 7, from: "Library", to: "Hand" } };
  const otherPlayerLoss: GameEvent = { type: "LifeChanged", data: { player_id: 2, amount: -3 } };
  const handToStack: GameEvent = { type: "ZoneChanged", data: { object_id: 8, from: "Hand", to: "Stack" } };
  const siblings: Array<[string, GameEvent]> = [
    ["life gain for the same player", gain],
    ["life loss for another player", otherPlayerLoss],
    ["a draw (ZoneChanged Library to Hand)", drawMove],
    ["a zone change Hand to Stack", handToStack],
  ];

  it.each(siblings)("%s after a boundary does not join the step before it", (_name, later) => {
    const before = shape([...sphinxHit(1)]);
    const events = [...sphinxHit(1), ...boundary, later];

    const steps = shape(events);

    expect(steps[0]).toEqual(before[0]);
    expect(steps).toHaveLength(2);
    expect(steps[1].types).toEqual([later.type]);
  });

  it.each(siblings)("%s with no boundary joins the step before it, as always", (_name, later) => {
    const steps = shape([...sphinxHit(1), later]);

    expect(steps).toHaveLength(1);
    expect(steps[0].types).toEqual(["DamageDealt", "LifeChanged", later.type]);
  });

  it("a boundary before any step costs nothing and does not block the first step", () => {
    const events = [...boundary, ...sphinxHit(1)];

    expect(shape(events).map((step) => step.types)).toEqual([["DamageDealt", "LifeChanged"]]);
  });

  it("power and toughness changes group per boundary, not across one", () => {
    const pump = (object_id: number): GameEvent => ({
      type: "PowerToughnessChanged",
      data: { object_id, kind: "BoundaryPresentation", incarnation: 0, power: 3, toughness: 3, power_delta: 1, toughness_delta: 1 },
    });

    expect(shape([pump(1), pump(2)]).map((step) => step.types)).toEqual([
      ["PowerToughnessChanged", "PowerToughnessChanged"],
    ]);
    expect(shape([pump(1), phaseChanged("End"), pump(2)]).map((step) => step.types)).toEqual([
      ["PowerToughnessChanged"],
      ["PowerToughnessChanged"],
    ]);
  });

  it("destructions group per boundary, not across one", () => {
    const destroyed = (object_id: number): GameEvent => ({
      type: "CreatureDestroyed",
      data: { object_id, source_id: null },
    });

    expect(shape([destroyed(1), destroyed(2)])).toHaveLength(1);
    expect(shape([destroyed(1), phaseChanged("End"), destroyed(2)])).toHaveLength(2);
  });

  it("a destruction with its move off the battlefield starts a new run after a boundary", () => {
    const dies = (object_id: number): GameEvent[] => [
      { type: "ZoneChanged", data: { object_id, from: "Battlefield", to: "Graveyard" } },
      { type: "CreatureDestroyed", data: { object_id, source_id: null } },
    ];

    expect(shape([...dies(1), ...dies(2)])).toHaveLength(1);
    expect(shape([...dies(1), phaseChanged("End"), ...dies(2)]).map((step) => step.types)).toEqual([
      ["ZoneChanged", "CreatureDestroyed"],
      ["ZoneChanged", "CreatureDestroyed"],
    ]);
  });
});
