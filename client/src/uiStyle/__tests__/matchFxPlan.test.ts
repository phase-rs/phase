import { describe, expect, it } from "vitest";

import { CARD_SLAM_FLIGHT_MS, type AnimationEvent, type AnimationStep } from "../../animation/types";
import { hitsShown, planAttackFx, planMatchFx } from "../matchFxPlan";

const step = (...events: AnimationEvent[]): AnimationStep => ({
  effects: events.map((event) => ({ event, duration: 500 })),
  duration: 500,
});
const hitPlayer = (player: number, amount: number): AnimationEvent =>
  ({ type: "DamageDealt", data: { source_id: 9, target: { Player: player }, amount, is_combat: true } });
const hitObject = (id: number, amount: number): AnimationEvent =>
  ({ type: "DamageDealt", data: { source_id: 9, target: { Object: id }, amount, is_combat: true } });
const kinds = (planned: ReturnType<typeof planMatchFx>) => planned.map((fx) => fx.kind);

describe("planMatchFx", () => {
  it("announces a cast by its object", () => {
    expect(planMatchFx(step({ type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 7 } }), 0))
      .toEqual([{ kind: "cast", anchor: null, delayMs: 0, value: 7 }]);
  });

  it("hurts the local player when the blow lands, and only that player", () => {
    const planned = planMatchFx(step(hitPlayer(0, 3)), 0);
    expect(kinds(planned)).toEqual(["strike", "hurt"]);
    expect(planned.every((fx) => fx.delayMs === CARD_SLAM_FLIGHT_MS)).toBe(true);
    expect(kinds(planMatchFx(step(hitPlayer(1, 3)), 0))).toEqual(["strike"]);
  });

  it("flashes once for several blows, as strong as the heaviest, never their sum", () => {
    const hurt = planMatchFx(step(hitPlayer(0, 2), hitPlayer(0, 4), hitPlayer(1, 9)), 0).filter((fx) => fx.kind === "hurt");
    expect(hurt).toEqual([{ kind: "hurt", anchor: null, delayMs: CARD_SLAM_FLIGHT_MS, value: 4 }]);
  });

  it("knows where a blow on a player came from, unless many landed as one", () => {
    expect(planMatchFx(step(hitPlayer(1, 3)), 0)[0]).toMatchObject({ kind: "strike", anchor: { player: 1 }, value: 3, from: 9 });
    const flurry = (total_damage: number): AnimationEvent =>
      ({ type: "GroupedDamageFlurry", data: { player_id: 1, source_ids: [2, 3], total_damage, hit_count: 2 } });
    expect(planMatchFx(step(flurry(4)), 0)[0].from).toBeUndefined();
    expect(kinds(planMatchFx(step(flurry(0)), 0))).not.toContain("strike");
  });

  it("counts several hits in one step as a combo", () => {
    const combo = planMatchFx(step(hitObject(4, 2), hitObject(5, 2), hitPlayer(1, 1)), 0).find((fx) => fx.kind === "combo");
    expect(combo?.value).toBe(3);
  });

  it("keeps counting attackers that strike in a step each", () => {
    expect(kinds(planMatchFx(step(hitPlayer(1, 3)), 0, 0))).not.toContain("combo");
    expect(planMatchFx(step(hitPlayer(1, 3)), 0, 2).find((fx) => fx.kind === "combo")?.value).toBe(3);
    expect(planMatchFx(step({ type: "CreatureDestroyed", data: { object_id: 3, source_id: null } }), 0, 2)
      .some((fx) => fx.kind === "combo")).toBe(false);
    expect(hitsShown(step(hitPlayer(1, 0)))).toBe(0);
  });

  it("charges once for a declared attack, and not for an attack with nobody", () => {
    const declared = (...attacker_ids: number[]) => planAttackFx([{ type: "AttackersDeclared", data: { attacker_ids, defending_player: 1 } }]);
    expect(declared(4, 5)).toEqual([{ kind: "attack", anchor: null, delayMs: 0, value: 2 }]);
    expect(declared()).toEqual([]);
  });

  it("counts a grouped flurry by its hits", () => {
    const flurry: AnimationEvent = { type: "GroupedDamageFlurry", data: { player_id: 1, source_ids: [2, 3], total_damage: 14, hit_count: 14 } };
    expect(planMatchFx(step(flurry), 0).find((fx) => fx.kind === "combo")?.value).toBe(14);
  });

  it("draws nothing for prevented damage, life loss or events it does not decorate", () => {
    expect(planMatchFx(step(
      hitPlayer(0, 0),
      { type: "LifeChanged", data: { player_id: 0, amount: -3 } },
    ), 0)).toEqual([]);
  });

  it("marks life gained and creatures destroyed", () => {
    expect(kinds(planMatchFx(step(
      { type: "LifeChanged", data: { player_id: 0, amount: 4 } },
      { type: "CreatureDestroyed", data: { object_id: 3, source_id: null } },
    ), 0))).toEqual(["heal", "ko"]);
  });
});
