import { describe, expect, it } from "vitest";

import { batch, stepsOf as normalizeBatchSteps, type Response } from "../../test/preventedDamageBatches.ts";
import { withPreventedHits } from "../preventedHits.ts";
import type { AnimationStep } from "../types.ts";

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

function stepsOf(name: string, responses: Response[] = batch(name).responses): AnimationStep[][] {
  return normalizeBatchSteps(name, { responses });
}

function idOf(cards: Record<string, string>, name: string): number {
  const id = Object.keys(cards).find((key) => cards[key] === name);
  if (id === undefined) throw new Error(`no ${name} in the batch`);
  return Number(id);
}

/** Each response of the fixture batch played on its own, in presentation order. */
function play(name: string, responses: Response[] = batch(name).responses): Played[] {
  const { cards } = batch(name);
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

    const fixture = batch("contested_shield");
    const giant = idOf(fixture.cards, "Hill Giant");
    const bears = idOf(fixture.cards, "Grizzly Bears");
    const response = fixture.responses[0]!;
    const played = withPreventedHits(structuredClone(response.events), response.combat);
    expect(played.events.map((event) => {
      switch (event.type) {
        case "DamageDealt": return `hit:${event.data.source_id}:${event.data.amount}`;
        case "LifeChanged": return `life:${event.data.player_id}:${event.data.amount}`;
        case "CombatDamageDealtToPlayer": return `total:${event.data.player_id}:${event.data.total_damage}`;
        case "CounterRemoved": return `counters:${event.data.object_id}:${event.data.count}`;
        default: return event.type;
      }
    })).toEqual([
      "ReplacementApplied",
      `hit:${giant}:0`,
      `life:${fixture.viewer}:-1`,
      `hit:${bears}:1`,
      `total:${fixture.viewer}:1`,
    ]);

    const steps = stepsOf("contested_shield")[0]!;
    const stepWithHit = (source: number) => steps.find(({ effects }) =>
      effects.some(({ event }) => event.type === "DamageDealt" && event.data.source_id === source));
    expect(stepWithHit(bears)?.effects.some(({ event }) =>
      event.type === "LifeChanged" && event.data.player_id === fixture.viewer && event.data.amount === -1)).toBe(true);
    expect(stepWithHit(giant)?.effects.some(({ event }) => event.type === "LifeChanged")).toBe(false);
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
    const mixed = batch("mixed_kinds");
    const responses = structuredClone(mixed.responses);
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

  it("shows Mending Hands before Fog in a flurry even when Fog stopped the earlier attackers", () => {
    const responses = batch("fog_swarm").responses.map((response) => ({
      ...response,
      events: response.events.flatMap((event) => {
        if (event.type !== "DamagePrevented" || !("Player" in event.data.target) || !event.data.hits) return [event];
        const { hits } = event.data;
        // Publish in shield order, but Fog stopped the first eight and Mending Hands stopped the last four.
        return [
          { ...event, data: { ...event.data, amount: 4, hits: hits.slice(8) } },
          { ...event, data: { ...event.data, amount: 8, hits: hits.slice(0, 8) } },
        ];
      }),
    }));
    const flurries = stepsOf("fog_swarm", responses)[0]!.flatMap(({ effects }) => effects)
      .filter(({ event }) => event.type === "GroupedDamageFlurry");
    expect(flurries).toMatchObject([{
      event: { data: { hit_count: 12, source_ids: Array.from({ length: 12 }, (_, index) => index + 1) } },
      prevented: [4, 8],
    }]);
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

  it.each([
    ["crusader_armors", [
      { hits: [["Mirran Crusader", "player", 0, [1, 1]]], shields: [] },
      { hits: [["Mirran Crusader", "player", 0, [1, 1]]], shields: [] },
    ]],
    ["knight_then_wurm", [
      { hits: [["White Knight", "player", 0, [1, 1]]], shields: [] },
      { hits: [["Craw Wurm", "player", 2, [4]]], shields: [] },
    ]],
    ["elves_armor", [
      { hits: [
        ["Llanowar Elves", "player", 0, [1]],
        ["Llanowar Elves", "player", 0, [1]],
        ["Llanowar Elves", "player", 0, [1]],
        ["Llanowar Elves", "player", 0, [1]],
        ["Llanowar Elves", "player", 0, [1]],
      ], shields: [] },
    ]],
    ["bears_armors", [
      { hits: [
        ["Grizzly Bears", "player", 0, [1, 1]],
        ["Grizzly Bears", "player", 0, [1, 1]],
        ["Grizzly Bears", "player", 0, [1, 1]],
      ], shields: [] },
    ]],
    ["awe_strike_exchange", [
      { hits: [["Hill Giant", "Grizzly Bears", 0, [3]], ["Grizzly Bears", "Hill Giant", 2, []]], shields: [] },
    ]],
    ["awe_strike_blocker", [
      { hits: [
        ["Hill Giant", "War Mammoth", 3, []],
        ["War Mammoth", "Hill Giant", 0, [3]],
        ["Llanowar Elves", "player", 1, []],
      ], shields: [] },
    ]],
    ["awe_strike_two_blockers", [
      { hits: [
        ["War Mammoth", "Grizzly Bears", 0, [1]],
        ["Grizzly Bears", "War Mammoth", 2, []],
        ["War Mammoth", "Grizzly Bears", 0, [2]],
        ["Grizzly Bears", "War Mammoth", 2, []],
      ], shields: [] },
    ]],
    ["awe_strike_first_striker", [
      { hits: [["White Knight", "Hill Giant", 0, [2]]], shields: [] },
      { hits: [["Hill Giant", "White Knight", 3, []]], shields: [] },
    ]],
    ["awe_strike_crusader", [
      { hits: [["Mirran Crusader", "Hill Giant", 0, [2]]], shields: [] },
      { hits: [["Mirran Crusader", "Hill Giant", 2, []], ["Hill Giant", "Mirran Crusader", 3, []]], shields: [] },
    ]],
    ["altisaur_defends", [
      { hits: [["Hill Giant", "Colossal Dreadmaw", 1, [2]], ["Colossal Dreadmaw", "Hill Giant", 6, []]], shields: [] },
    ]],
    ["altisaur_attacks", [
      { hits: [
        ["Colossal Dreadmaw", "Hill Giant", 3, []],
        ["Hill Giant", "Colossal Dreadmaw", 1, [2]],
        ["Colossal Dreadmaw", "player", 3, []],
      ], shields: [] },
    ]],
    ["fog_two_attackers", [
      { hits: [["Hill Giant", "player", 0, [3]], ["Grizzly Bears", "player", 0, [2]]], shields: [] },
    ]],
    ["fog_two_targets", [
      { hits: [
        ["Hill Giant", "player", 0, [3]],
        ["War Mammoth", "Grizzly Bears", 0, [2]],
        ["Grizzly Bears", "War Mammoth", 0, [2]],
        ["War Mammoth", "player", 0, [1]],
      ], shields: [] },
    ]],
    ["armor_then_awe_strike", [
      { hits: [["Baneslayer Angel", "player", 0, [1, 4]]], shields: [] },
    ]],
    ["jace_contested", [
      { hits: [["Hill Giant", "Jace Beleren", 0, [3]], ["Grizzly Bears", "Jace Beleren", 1, [1]]], shields: [] },
    ]],
    ["three_players", [
      { hits: [["Hill Giant", "player", 0, [3]], ["Grizzly Bears", "player", 2, []]], shields: [] },
    ]],
    ["ballista_awe_strike", [
      { hits: [["Walking Ballista", "player", 0, [1]]], shields: [] },
      { hits: [["Walking Ballista", "player", 1, []]], shields: [] },
    ]],
    ["fight_awe_strike", [
      { hits: [["Grizzly Bears", "Hill Giant", 2, []], ["Hill Giant", "Grizzly Bears", 0, [3]]], shields: [] },
    ]],
    ["kogla_awe_strike", [
      { hits: [["Grizzly Bears", "Kogla, the Titan Ape", 2, []], ["Kogla, the Titan Ape", "Grizzly Bears", 0, [7]]], shields: [] },
    ]],
  ] as [string, Played[]][])("%s: plays the engine's hits in presentation order", (name, expected) => {
    expect(play(name)).toEqual(expected);
  });

  it("awe_strike_first_striker: auto-passes keep the prevented first strike apart from the regular hit", () => {
    const name = "awe_strike_first_striker";
    const { cards, responses } = batch(name);
    const [first, second] = responses as [Response, Response];
    const [steps] = stepsOf(name, [{
      combat: first.combat,
      // The active player's pass hands priority to player 1. The next pass deals regular damage.
      events: [
        ...first.events,
        { type: "PriorityPassed", data: { player_id: 1 } },
        ...second.events,
      ],
    }]);
    const hitSteps = steps!.map((step) => presented([step], cards).hits).filter((hits) => hits.length > 0);
    expect(hitSteps).toEqual([
      [["White Knight", "Hill Giant", 0, [2]]],
      [["Hill Giant", "White Knight", 3, []]],
    ]);
  });

  it("jace_contested: the counter removal sits between the prevented Giant and the Bears' hit", () => {
    const fixture = batch("jace_contested");
    const giant = idOf(fixture.cards, "Hill Giant");
    const bears = idOf(fixture.cards, "Grizzly Bears");
    const jace = idOf(fixture.cards, "Jace Beleren");
    const steps = stepsOf("jace_contested")[0]!;
    const giantStep = steps.findIndex(({ effects }) =>
      effects.some(({ event }) => event.type === "DamageDealt" && event.data.source_id === giant));
    const counterStep = steps.findIndex(({ effects }) =>
      effects.some(({ event }) => event.type === "CounterRemoved" && event.data.object_id === jace));
    const bearsStep = steps.findIndex(({ effects }) =>
      effects.some(({ event }) => event.type === "DamageDealt" && event.data.source_id === bears));
    expect([giantStep, counterStep, bearsStep]).toEqual([0, 1, 2]);
    expect(steps[giantStep]!.effects.some(({ event }) => event.type === "CounterRemoved")).toBe(false);
  });

  it("three_players: the life loss joins the Bears' hit, not the prevented Giant's", () => {
    const fixture = batch("three_players");
    const giant = idOf(fixture.cards, "Hill Giant");
    const bears = idOf(fixture.cards, "Grizzly Bears");
    const steps = stepsOf("three_players")[0]!;
    const stepWithHit = (source: number) => steps.find(({ effects }) =>
      effects.some(({ event }) => event.type === "DamageDealt" && event.data.source_id === source));
    expect(stepWithHit(bears)?.effects.some(({ event }) =>
      event.type === "LifeChanged" && event.data.player_id === 2 && event.data.amount === -2)).toBe(true);
    expect(stepWithHit(giant)?.effects.some(({ event }) => event.type === "LifeChanged")).toBe(false);
  });

  it("elves_mending_hands: twelve attackers become one flurry with 8 dealt and 4 prevented", () => {
    expect(play("elves_mending_hands")).toEqual([{ hits: [], shields: [] }]);
    const flurries = stepsOf("elves_mending_hands")[0]!.flatMap(({ effects }) => effects)
      .filter(({ event }) => event.type === "GroupedDamageFlurry");
    expect(flurries).toHaveLength(1);
    expect(flurries[0]).toMatchObject({
      event: { data: { total_damage: 8, hit_count: 12 } },
      prevented: [4],
    });
  });

  it("fog_trampler_in_swarm: the blocked trampler's rest joins the flurry and its one shield", () => {
    expect(play("fog_trampler_in_swarm")).toEqual([{
      hits: [
        ["War Mammoth", "Grizzly Bears", 0, [2]],
        ["Grizzly Bears", "War Mammoth", 0, [2]],
      ],
      shields: [],
    }]);
    const flurries = stepsOf("fog_trampler_in_swarm")[0]!.flatMap(({ effects }) => effects)
      .filter(({ event }) => event.type === "GroupedDamageFlurry");
    expect(flurries).toHaveLength(1);
    expect(flurries[0]).toMatchObject({ event: { data: { total_damage: 0, hit_count: 13 } }, prevented: [13] });
  });

  it("ballista_awe_strike: both hits are noncombat", () => {
    for (const response of stepsOf("ballista_awe_strike")) {
      const hit = response.flatMap(({ effects }) => effects)
        .find(({ event }) => event.type === "DamageDealt");
      expect(hit?.event).toMatchObject({ type: "DamageDealt", data: { is_combat: false } });
    }
  });

  it("keeps reciprocal Ballista shots from separate effects in separate steps", () => {
    const name = "ballistas_in_separate_resolutions";
    const { cards, responses } = batch(name);
    expect(responses).toHaveLength(1);
    // Distinct engine batches still part the two shots with every legacy separator removed.
    const withoutBoundaries = responses.map((response) => ({
      ...response,
      events: response.events.filter(({ type }) =>
        type !== "PriorityPassed" && type !== "EffectResolved" && type !== "PhaseChanged"),
    }));
    for (const read of [responses, withoutBoundaries]) {
      const hitsByStep = stepsOf(name, read)[0]!.map((step) => presented([step], cards).hits)
        .filter((hits) => hits.length > 0);
      expect(hitsByStep).toEqual([
        [["Walking Ballista", "Walking Ballista", 0, [1]]],
        [["Walking Ballista", "Walking Ballista", 1, []]],
      ]);
    }
  });

  it("fight_awe_strike: both hits are noncombat", () => {
    const hits = stepsOf("fight_awe_strike")[0]!.flatMap(({ effects }) => effects)
      .filter(({ event }) => event.type === "DamageDealt");
    expect(hits).toHaveLength(2);
    for (const hit of hits) expect(hit.event).toMatchObject({ type: "DamageDealt", data: { is_combat: false } });
  });
});
