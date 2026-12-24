import { describe, expect, it } from "vitest";
import type { CombatState } from "../../adapter/types.ts";
import { blockedAttackers, blockingCreatures } from "../combatView.ts";

const combat: CombatState = {
  attackers: [
    { object_id: 100, defending_player: 0, attack_target: { type: "Player", data: 0 }, blocked: true },
    { object_id: 101, defending_player: 0, attack_target: { type: "Player", data: 0 }, blocked: false },
  ],
  blocker_assignments: {}, blocker_to_attacker: { 20: [] }, blockers_declared_by: [],
  pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
  damage_step_index: null, pending_damage: [], regular_damage_done: false,
};

describe("combat display membership", () => {
  it("keeps the engine's blocked flag after every blocker leaves", () => {
    expect(blockedAttackers(combat.attackers)).toEqual(new Set([100]));
  });
  it("keeps a blocking creature whose attacker list is empty", () => {
    expect(blockingCreatures(combat)).toEqual(new Set([20]));
  });
});
