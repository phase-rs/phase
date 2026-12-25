import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import type { CombatState, GameEvent, GameState } from "../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { normalizeEvents } from "../eventNormalizer.ts";
import type { AnimationStep } from "../types.ts";

interface Response {
  combat: CombatState | null;
  events: GameEvent[];
}

interface Batch {
  viewer: number;
  cards: Record<string, string>;
  responses: Response[];
}

const fixturesDir = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "../../../../fixtures/adapter-contract",
);
const batches = JSON.parse(
  readFileSync(resolve(fixturesDir, "prevented_damage_batches.json"), "utf8"),
) as Record<string, Batch>;

/** Printed power and toughness of the fixture's creatures. */
const printed: Record<string, [number, number]> = {
  "Baneslayer Angel": [5, 5],
  "Child of Night": [2, 1],
  "Colossal Dreadmaw": [6, 6],
  "Craw Wurm": [6, 4],
  "Grizzly Bears": [2, 2],
  "Hill Giant": [3, 3],
  "Llanowar Elves": [1, 1],
  "Palisade Giant": [2, 7],
  "Rhox Faithmender": [1, 5],
  "Serra Angel": [4, 4],
  "War Mammoth": [3, 3],
};

function stateFor(cards: Record<string, string>, combat: CombatState | null): GameState {
  const objects = Object.entries(cards).map(([id, name]) => {
    const stats = printed[name];
    if (!stats) return buildGameObject({ id: Number(id), name });
    const [power, toughness] = stats;
    return buildGameObject({
      id: Number(id),
      name,
      power,
      toughness,
      base_power: power,
      base_toughness: toughness,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    });
  });
  return buildGameState({ objects: buildObjectMap(...objects), combat });
}

type Hit = [source: string, target: string, dealt: number, prevented: number[]];

interface Played {
  /** Shown hits in presentation order: [source card, target card or player, dealt, prevented]. */
  hits: Hit[];
  /** Shields with no hit to show, each as [amount]. */
  shields: number[][];
}

function presented(steps: AnimationStep[], cards: Record<string, string>): Played {
  const hits: Hit[] = [];
  const shields: number[][] = [];
  for (const { effects } of steps) {
    for (const { event, prevented } of effects) {
      if (event.type === "DamageDealt") {
        const { source_id, target, amount } = event.data;
        hits.push([
          cards[String(source_id)] ?? `object ${source_id}`,
          "Object" in target ? (cards[String(target.Object)] ?? `object ${target.Object}`) : "player",
          amount,
          prevented ? [...prevented] : [],
        ]);
      } else if (event.type === "DamagePrevented") {
        shields.push([event.data.amount]);
      }
    }
  }
  return { hits, shields };
}

function stepsOf(name: string, responses: Response[] = batches[name]!.responses): AnimationStep[][] {
  const { cards } = batches[name]!;
  return responses.map((response) => normalizeEvents(response.events, {
    preEventState: stateFor(cards, response.combat),
  }));
}

/** Each response of the fixture batch played on its own, in presentation order. */
function play(name: string, responses: Response[] = batches[name]!.responses): Played[] {
  const { cards } = batches[name]!;
  return stepsOf(name, responses).map((steps) => presented(steps, cards));
}

describe("prevented damage batches written by the engine", () => {
  it("lifelink_choice: Baneslayer Angel's swing is dealt, while the later shield has no hit to join", () => {
    expect(play("lifelink_choice")).toEqual([
      { hits: [["Baneslayer Angel", "player", 1, []]], shields: [] },
      { hits: [], shields: [[4]] },
    ]);
  });

  it("contested_shield: Hill Giant swings before the Grizzly Bears whose hit takes the life", () => {
    expect(play("contested_shield")).toEqual([
      { hits: [["Hill Giant", "player", 0, [3]], ["Grizzly Bears", "player", 1, [1]]], shields: [] },
    ]);

    const steps = stepsOf("contested_shield")[0]!;
    const stepWithHit = (source: number) => steps.find(({ effects }) =>
      effects.some(({ event }) => event.type === "DamageDealt" && event.data.source_id === source));
    expect(stepWithHit(2)?.effects.some(({ event }) =>
      event.type === "LifeChanged" && event.data.player_id === 1 && event.data.amount === -1)).toBe(true);
    expect(stepWithHit(1)?.effects.some(({ event }) => event.type === "LifeChanged")).toBe(false);
  });

  it("mixed_kinds: response 1 deals both hits; response 2 plays each share by its kind", () => {
    expect(play("mixed_kinds")).toEqual([
      {
        hits: [
          ["War Mammoth", "Grizzly Bears", 2, []],
          ["Rhox Faithmender", "Hill Giant", 1, []],
        ],
        shields: [],
      },
      {
        hits: [
          ["War Mammoth", "player", 0, [1]],
          ["Grizzly Bears", "War Mammoth", 0, [2]],
          ["Hill Giant", "Rhox Faithmender", 0, [3]],
          ["Comeuppance", "War Mammoth", 0, [1]],
        ],
        shields: [],
      },
    ]);
  });

  it("mixed_kinds: shares without kind or ended stay whole reports, with no hit", () => {
    const responses = structuredClone(batches.mixed_kinds!.responses);
    for (const { events } of responses) {
      for (const event of events) {
        if (event.type !== "DamagePrevented") continue;
        for (const share of event.data.hits ?? []) {
          delete share.kind;
          delete share.ended;
        }
      }
    }

    const played = play("mixed_kinds", responses);
    expect(played[0]?.hits).toEqual([
      ["War Mammoth", "Grizzly Bears", 2, []],
      ["Rhox Faithmender", "Hill Giant", 1, []],
    ]);
    expect(played[1]).toEqual({ hits: [], shields: [[3], [3], [1]] });
  });

  it("two_hits_one_ended: Colossal Dreadmaw's hit on Palisade Giant shows once with Mending Hands' shield", () => {
    expect(play("two_hits_one_ended")).toEqual([
      {
        hits: [
          ["Grizzly Bears", "Colossal Dreadmaw", 2, []],
          ["Colossal Dreadmaw", "Palisade Giant", 2, [4]],
        ],
        shields: [],
      },
    ]);
  });

  it("redirected_lifelink: Baneslayer Angel swings once at Palisade Giant, and the later shield joins no second swing", () => {
    expect(play("redirected_lifelink")).toEqual([
      { hits: [["Baneslayer Angel", "Palisade Giant", 1, []]], shields: [] },
      { hits: [], shields: [[4]] },
      { hits: [["Serra Angel", "Baneslayer Angel", 4, []], ["Serra Angel", "Baneslayer Angel", 4, []]], shields: [] },
    ]);
  });

  it("paused_leftover: Hill Giant swings after the choice; Child of Night's earlier hit gets only its shield", () => {
    expect(play("paused_leftover")).toEqual([
      { hits: [["Child of Night", "player", 1, []]], shields: [] },
      { hits: [["Hill Giant", "player", 0, [3]]], shields: [[1]] },
    ]);
  });

  it("fog_swarm: twelve unblocked attackers are one flurry with one shield, though the third is blocked", () => {
    const [played] = play("fog_swarm");
    expect(played).toEqual({
      hits: [["Hill Giant", "Grizzly Bears", 0, [3]], ["Grizzly Bears", "Hill Giant", 0, [2]]],
      shields: [],
    });
    const flurries = stepsOf("fog_swarm")[0]!.flatMap(({ effects }) => effects)
      .filter(({ event }) => event.type === "GroupedDamageFlurry");
    expect(flurries).toHaveLength(1);
    expect(flurries[0]).toMatchObject({ event: { data: { total_damage: 0, hit_count: 12 } }, prevented: [12] });
  });

  it.each([
    ["comeuppance_alone", [["Hill Giant", "player", 0, [3]], ["Comeuppance", "Hill Giant", 3, []]]],
    ["passage_then_comeuppance", [["War Mammoth", "player", 0, [3]], ["Comeuppance", "War Mammoth", 0, [3]]]],
    ["comeuppance_mixed", [
      ["War Mammoth", "player", 0, [3]], ["Comeuppance", "War Mammoth", 3, []],
      ["Hill Giant", "Grizzly Bears", 3, []], ["Grizzly Bears", "Hill Giant", 2, []],
    ]],
  ])("%s: the attacker swings before Comeuppance deals back", (name, hits) => {
    expect(play(name)).toEqual([{ hits, shields: [] }]);
  });

  it("rest_then_fog: Mending Hands and Fog show on Craw Wurm's one swing in report order", () => {
    expect(play("rest_then_fog")).toEqual([
      { hits: [["Craw Wurm", "player", 0, [4, 2]]], shields: [] },
    ]);
  });

  it("fog_then_rest: Fog's report before Mending Hands keeps its order on the same swing", () => {
    expect(play("fog_then_rest")).toEqual([
      { hits: [["Craw Wurm", "player", 0, [2, 4]]], shields: [] },
    ]);
  });

  it("doubled_rest: Craw Wurm deals 4 with 4 prevented", () => {
    expect(play("doubled_rest")).toEqual([
      { hits: [["Craw Wurm", "player", 4, [4]]], shields: [] },
    ]);
  });

  it("shock_heal: Shock deals 1 noncombat with 1 prevented", () => {
    expect(play("shock_heal")).toEqual([
      { hits: [["Shock", "player", 1, [1]]], shields: [] },
    ]);
    const effect = stepsOf("shock_heal")[0]!.flatMap(({ effects }) => effects)
      .find(({ event }) => event.type === "DamageDealt");
    expect(effect?.event).toMatchObject({ type: "DamageDealt", data: { is_combat: false } });
  });

  it("shock_mending_hands: Shock's fully prevented hit swings for 0 with Mending Hands' shield of 2", () => {
    expect(play("shock_mending_hands")).toEqual([
      { hits: [["Shock", "player", 0, [2]]], shields: [] },
    ]);
    const effect = stepsOf("shock_mending_hands")[0]!.flatMap(({ effects }) => effects)
      .find(({ event }) => event.type === "DamageDealt");
    expect(effect?.event).toMatchObject({ type: "DamageDealt", data: { is_combat: false } });
  });
});
