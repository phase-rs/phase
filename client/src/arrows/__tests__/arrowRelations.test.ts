import { describe, expect, it } from "vitest";

import type { AttackTarget, GameState, ObjectId, StackTargetDisplay } from "../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildFormatConfig, buildGameState, buildPlayers, buildStackEntry } from "../../test/factories/gameStateFactory.ts";
import { attackRelations, blockRelations, targetRelations } from "../arrowRelations.ts";

const NO_COMBAT = {
  blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
  pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
  damage_step_index: null, pending_damage: [], regular_damage_done: false,
};

function attackBy(attacker: ObjectId, controller: number, target: AttackTarget | null, defender: number, seats: number[], blocked = false) {
  return buildGameState({
    players: buildPlayers(seats),
    seat_order: seats,
    objects: buildObjectMap(
      buildGameObject({ name: "Hill Giant", id: attacker, controller }),
      buildGameObject({ name: "Jace Beleren", id: 50, controller: 2 }),
    ),
    derived: { attack_targets: target ? { [attacker]: target } : {} },
    combat: {
      ...NO_COMBAT,
      attackers: [{ object_id: attacker, defending_player: defender, attack_target: target ?? { type: "Player", data: defender }, blocked }],
    },
  });
}

describe("attackRelations", () => {
  it.each([3, 4, 8])("has an arrow for an attack on a player at a table of %i", (count) => {
    const seats = Array.from({ length: count }, (_, id) => id);
    expect(attackRelations(attackBy(100, 1, { type: "Player", data: 0 }, 0, seats), 0)).toMatchObject([
      { key: "100->p0", tone: "attack", source: 100, seat: 0, objectIds: [100], playerIds: [0, 1], concerning: true },
    ]);
  });

  it("leaves the attack on the only opponent unsaid, but not one on their planeswalker", () => {
    expect(attackRelations(attackBy(100, 0, { type: "Player", data: 1 }, 1, [0, 1]), 0)).toEqual([]);
    expect(attackRelations(attackBy(100, 0, { type: "Planeswalker", data: 50 }, 1, [0, 1]), 0)).toMatchObject([
      { key: "100->o50", objectIds: [100, 50], playerIds: [0, 2] },
    ]);
  });

  it("points at the seat's plate when the planeswalker's card doesn't show", () => {
    const [relation] = attackRelations(attackBy(100, 1, { type: "Planeswalker", data: 50 }, 2, [0, 1, 2]), 0);
    expect(relation.to).toEqual([
      '[data-object-id="50"]', '[data-grouped-ids~="50"]',
      'div[data-player-hud="2"]', 'button[data-player-hud="2"]', '[data-player-hud="2"]',
    ]);
    expect(relation.seat).toBeUndefined();
  });

  it("uses the engine's target seat in a team game", () => {
    const state: GameState = {
      ...attackBy(100, 2, { type: "Player", data: 0 }, 0, [0, 1, 2, 3]),
      format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
    };
    expect(attackRelations(state, 1).map(({ key }) => key)).toEqual(["100->p0"]);
  });

  // CR 506.4c
  it("has none for an attacker whose target has left combat", () => {
    expect(attackRelations(attackBy(100, 1, null, 0, [0, 1, 2]), 0)).toEqual([]);
  });

  // CR 509.1h
  it("keeps an attacker blocked after its last blocker has left", () => {
    expect(attackRelations(attackBy(100, 1, { type: "Player", data: 0 }, 0, [0, 1, 2], true), 0)).toMatchObject([{ blocked: true }]);
  });

  it("sets an attack between two other seats apart", () => {
    const state = attackBy(100, 1, { type: "Player", data: 2 }, 2, [0, 1, 2]);
    expect([0, 1, 2].map((viewer) => attackRelations(state, viewer)[0].concerning)).toEqual([false, true, true]);
  });
});

describe("blockRelations", () => {
  const state = buildGameState({
    players: buildPlayers([0, 1, 2]),
    seat_order: [0, 1, 2],
    objects: buildObjectMap(
      buildGameObject({ name: "Grizzly Bears", id: 20, controller: 2 }),
      buildGameObject({ name: "Hill Giant", id: 100, controller: 1 }),
      buildGameObject({ name: "Serra Angel", id: 101, controller: 1 }),
    ),
    combat: { ...NO_COMBAT, attackers: [], blocker_assignments: { 100: [20] } },
    derived: { blocker_assignment_pairs: [[20, 100]] },
  });

  it("names a block once, whether chosen, committed or both", () => {
    expect(blockRelations(state, [[20, 100], [20, 101]], 2).map(({ key }) => key)).toEqual(["20:100", "20:101"]);
    expect(blockRelations(null, [], 0)).toEqual([]);
  });

  it("belongs to both creatures and both their seats", () => {
    expect(blockRelations(state, [], 0)).toMatchObject([
      { tone: "block", source: 20, objectIds: [20, 100], playerIds: [2, 1], concerning: false },
    ]);
    expect(blockRelations(state, [], 1)[0].concerning).toBe(true);
  });
});

describe("targetRelations", () => {
  const SPELL = 7;
  const OTHER = 8;
  const objects = buildObjectMap(
    { ...buildGameObject({ name: "Grizzly Bears", id: 42, controller: 2 }), zone: "Battlefield" },
    { ...buildGameObject({ name: "Hill Giant", id: 43, controller: 0, owner: 0 }), zone: "Graveyard" },
  );
  /** The arrows of `spell`, on the stack above another entry. */
  const relations = (spell: string, targets: StackTargetDisplay[], shown: Partial<Parameters<typeof targetRelations>[1]> = {}, below = [OTHER]) =>
    targetRelations([...below, SPELL].map((id) => buildStackEntry({ id, source_id: id })), {
      details: { [SPELL]: { source_name: spell, kind_label: "Spell", targets } },
      objects,
      activeEntryId: SPELL,
      held: new Set(),
      representatives: new Map(),
      ...shown,
    });

  it("has one arrow for each target, objects and players alike", () => {
    expect(relations("Arc Trail", [{ target: { Object: 42 }, label: "Grizzly Bears" }, { target: { Player: 3 }, label: "Player 4" }])).toMatchObject([
      { key: "7-0", tone: "target", source: SPELL, objectIds: [SPELL, 42], waiting: false },
      { key: "7-1", tone: "target", source: SPELL, seat: 3, playerIds: [3], waiting: false },
    ]);
  });

  it("leaves out a target that is no longer the same object", () => {
    expect(relations("Lightning Bolt", [{ target: { Object: 42 }, label: "Grizzly Bears", current: false }])).toEqual([]);
  });

  it("falls back to the controller's plate for a permanent only", () => {
    const [bears] = relations("Lightning Bolt", [{ target: { Object: 42 }, label: "Grizzly Bears" }]);
    const [giant] = relations("Disentomb", [{ target: { Object: 43 }, label: "Hill Giant" }]);
    expect(bears.to).toContain('div[data-player-hud="2"]');
    expect(giant.to.join()).not.toContain("data-player-hud");
  });

  it("points at the card drawn for a targeted spell, and starts on a held cast's copy", () => {
    // Two Shocks on the stack share the row of the first.
    const rows = new Map([[10, 10], [12, 10]]);
    const [arrow] = relations("Counterspell", [{ target: { Object: 12 }, label: "Shock" }], { representatives: rows, held: new Set([SPELL]) }, [10, 12]);
    expect(arrow.to).toEqual(['[data-stack-entry="10"]']);
    expect(arrow.from).toEqual(['[data-pending-cast-hold="7"]']);
  });

  it("marks the arrows of an entry that isn't looked at as waiting", () => {
    expect(relations("Lightning Bolt", [{ target: { Object: 42 }, label: "Grizzly Bears" }], { activeEntryId: OTHER })).toMatchObject([{ waiting: true }]);
  });
});
