import { describe, expect, it } from "vitest";

import type { AnimationEvent } from "../../animation/types";
import { hitsLanded, planAttackFx, planFx } from "../matchFxPlan";

const hitPlayer = (player: number, amount: number): AnimationEvent =>
  ({ type: "DamageDealt", data: { source_id: 9, target: { Player: player }, amount, is_combat: true } });
const flurry = (total_damage: number, hit_count: number, damaging_hit_count: number): AnimationEvent =>
  ({ type: "GroupedDamageFlurry", data: { player_id: 1, source_ids: [2, 3], total_damage, hit_count, damaging_hit_count } });

describe("planFx", () => {
  it("announces a cast by its object", () => {
    expect(planFx({ type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 7 } }))
      .toEqual({ kind: "cast", anchor: null, value: 7 });
  });

  it("knows where a blow on a player came from, unless many landed as one", () => {
    expect(planFx(hitPlayer(1, 3))).toEqual({ kind: "strike", anchor: { player: 1 }, value: 3, from: 9 });
    expect(planFx(flurry(4, 2, 2))).toEqual({ kind: "strike", anchor: { player: 1 }, value: 4 });
  });

  it("draws nothing for prevented damage, life loss or events it does not decorate", () => {
    expect(planFx(hitPlayer(0, 0))).toBeNull();
    expect(planFx(flurry(0, 12, 0))).toBeNull();
    expect(planFx({ type: "LifeChanged", data: { player_id: 0, amount: -3 } })).toBeNull();
  });

  it("marks life gained and creatures destroyed", () => {
    expect(planFx({ type: "LifeChanged", data: { player_id: 0, amount: 4 } })?.kind).toBe("heal");
    expect(planFx({ type: "CreatureDestroyed", data: { object_id: 3, source_id: null } })?.kind).toBe("ko");
  });

  it("counts the hits that hurt, one by one or grouped", () => {
    expect(hitsLanded(hitPlayer(1, 3))).toBe(1);
    expect(hitsLanded(hitPlayer(1, 0))).toBe(0);
    expect(hitsLanded(flurry(8, 12, 8))).toBe(8);
    expect(hitsLanded(flurry(0, 12, 0))).toBe(0);
  });

  it("charges once for a declared attack, and not for an attack with nobody", () => {
    const declared = (...attacker_ids: number[]) => planAttackFx([{ type: "AttackersDeclared", data: { attacker_ids, defending_player: 1 } }]);
    expect(declared(4, 5)).toEqual({ kind: "attack", anchor: null, value: 2 });
    expect(declared()).toBeNull();
  });
});
