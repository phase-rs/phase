import { describe, expect, it } from "vitest";

import type { GameEvent, GameObject, StackEntry } from "../../adapter/types";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory";
import { buildGameState, buildPlayers, buildStackEntry, gameStateFactory } from "../../test/factories/gameStateFactory";
import type { AnimationStep } from "../types";
import { normalizeEvents } from "../eventNormalizer";
import {
  EVENT_DURATIONS,
  GROUPED_COMBAT_DAMAGE_DURATION_MS,
  GROUPED_COMBAT_DAMAGE_THRESHOLD,
  GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS,
  GROUPED_TOKEN_CREATION_THRESHOLD,
  isGainOfSource,
  isLossOfHit,
} from "../types";

function combatPlayerDamage(sourceId: number, playerId = 0, amount = 1): GameEvent {
  return { type: "DamageDealt", data: { source_id: sourceId, target: { Player: playerId }, amount, is_combat: true } };
}

function lifeChanged(playerId = 0, amount = -1, newTotal?: number): GameEvent {
  const new_total = newTotal === undefined ? undefined : { total: newTotal };
  return { type: "LifeChanged", data: { player_id: playerId, amount, new_total } };
}

/** The life loss that `sourceId`'s damage causes (CR 120.3a), reported before it. */
function damageLoss(sourceId: number, playerId = 0, amount = -1, newTotal?: number): GameEvent {
  const new_total = newTotal === undefined ? undefined : { total: newTotal };
  return { type: "LifeChanged", data: { player_id: playerId, amount, new_total, damage_source: sourceId } };
}

function poisonCounterChanged(playerId = 0, amount = 1): GameEvent {
  return { type: "PlayerCounterChanged", data: { player: playerId, counter_kind: "Poison", delta: amount } };
}

function combatAggregate(sourceIds: number[], playerId = 0, amount = 1): GameEvent {
  return {
    type: "CombatDamageDealtToPlayer",
    data: {
      player_id: playerId,
      source_amounts: sourceIds.map((sourceId) => [sourceId, amount]),
      total_damage: sourceIds.length * amount,
    },
  };
}

function tokenCreated(objectId: number): GameEvent {
  return { type: "TokenCreated", data: { object_id: objectId, name: "Squirrel", source_id: 99 } };
}

function tokenEtbPair(objectId: number): GameEvent[] {
  return [
    { type: "ZoneChanged", data: { object_id: objectId, from: "Exile", to: "Battlefield" } },
    tokenCreated(objectId),
  ];
}

function counterAdded(objectId: number): GameEvent {
  return { type: "CounterAdded", data: { object_id: objectId, counter_type: "+1/+1", count: 1 } };
}

function expectGroupedFlurry(event: AnimationStep["effects"][number]["event"]) {
  expect(event.type).toBe("GroupedDamageFlurry");
  if (event.type !== "GroupedDamageFlurry") throw new Error("Expected GroupedDamageFlurry");
  return event;
}

function expectLifeChanged(event: AnimationStep["effects"][number]["event"]) {
  expect(event.type).toBe("LifeChanged");
  if (event.type !== "LifeChanged") throw new Error("Expected LifeChanged");
  return event;
}

function disclosedDraw(player_id: number, object_id: number): GameEvent[] {
  return [
    { type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand", record: { owner: player_id } } },
    { type: "CardDrawn", data: { object_id, player_id, nth_in_turn: 1, nth_in_step: 1 } },
  ];
}

describe("normalizeEvents", () => {
  it("returns empty array for empty events", () => {
    expect(normalizeEvents([])).toEqual([]);
  });

  it("skips non-visual events", () => {
    const events: GameEvent[] = [
      { type: "PriorityPassed", data: { player_id: 0 } },
      { type: "MulliganStarted" },
      { type: "GameStarted" },
      { type: "ManaAdded", data: { player_id: 0, mana_type: "White", source_id: 1 } },
      { type: "DamageCleared", data: { object_id: 1 } },
      { type: "CardsDrawn", data: { player_id: 0, count: 1 } },
      { type: "PermanentTapped", data: { object_id: 1 } },
      { type: "PermanentUntapped", data: { object_id: 1 } },
      { type: "Milled", data: { player_id: 0, object_id: 1, to: "Graveyard" } },
    ];

    expect(normalizeEvents(events)).toEqual([]);
  });

  it("does not give an emblem announcement an animation step or delay another step", () => {
    const emblem: GameEvent = { type: "EmblemCreated", data: { player_id: 1, object_id: 101 } };
    const neighboringEvents = tokenEtbPair(102);
    const baseline = normalizeEvents(neighboringEvents);

    expect(baseline.length).toBeGreaterThan(0);
    expect(normalizeEvents([emblem])).toEqual([]);
    expect(normalizeEvents([emblem, ...neighboringEvents, emblem])).toEqual(baseline);
  });

  it("uses the longest owner's stagger, not the table's draw count, and keeps one cue per draw", () => {
    const draws: GameEvent[] = [4, 2, 4, 0, 2].flatMap((seat, index): GameEvent[] => {
      const id = 100 + index;
      return [
        { type: "CardDrawn", data: { player_id: seat, object_id: id, nth_in_turn: 1, nth_in_step: 1 } },
        { type: "ZoneChanged", data: { object_id: id, from: "Library", to: "Hand" } },
      ];
    });
    const [step] = normalizeEvents(draws, { pacingMultipliers: { effects: 2, banners: 1, combat: 1 } });
    expect(step.effects.map((effect) => effect.drawFlight?.delayMs)).toEqual([0, 0, 240, 0, 240]);
    expect(step.effects.map((effect) => effect.drawFlight?.ownerId)).toEqual([4, 2, 4, 0, 2]);
    expect(step.duration).toBe(1140);
    expect(normalizeEvents(draws, { skipDrawMotion: true })[0]?.duration).toBe(0);
    expect(step.effects.every((effect) => effect.drawSound)).toBe(true);
  });

  it("fits 200 draws into an 840 ms launch window without changing their order", () => {
    const events = Array.from({ length: 200 }, (_, object_id): GameEvent[] => [
      { type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand" } },
      { type: "CardDrawn", data: { object_id, player_id: 2, nth_in_turn: object_id + 1, nth_in_step: object_id + 1 } },
    ]).flat();
    const [step] = normalizeEvents(events);
    const delays = step.effects.map((effect) => effect.drawFlight!.delayMs);
    expect(delays[0]).toBe(0);
    expect(delays[199]).toBeCloseTo(840);
    expect(delays.every((delay, index) => index === 0 || delay > delays[index - 1])).toBe(true);
    expect(step.duration).toBeCloseTo(1290);
  });

  it("preserves an unpaired draw marker as an audible zero-duration beat", () => {
    const event: GameEvent = { type: "CardDrawn", data: { player_id: 2, object_id: 12, nth_in_turn: 1, nth_in_step: 1 } };
    expect(normalizeEvents([event])).toEqual([{ effects: [{ event, duration: 0 }], duration: 0 }]);
  });

  it("treats only a CardDrawn-reported move as a draw, not a tutor's library-to-hand search (CR 121.5)", () => {
    // Demonic Tutor: "Search your library for a card, put that card into your hand, then shuffle."
    const tutor: GameEvent = { type: "ZoneChanged", data: { object_id: 7, from: "Library", to: "Hand" } };
    const [tutorStep] = normalizeEvents([tutor]);
    expect(tutorStep.effects).toHaveLength(1);
    expect(tutorStep.effects[0].drawFlight).toBeUndefined();
    expect(tutorStep.effects[0].drawSound).toBeUndefined();
    expect(tutorStep.effects[0].duration).toBe(EVENT_DURATIONS.ZoneChanged);

    // Opt: "Scry 1. Draw a card." — its move is paired with the draw marker.
    const [optStep] = normalizeEvents([
      { type: "ZoneChanged", data: { object_id: 8, from: "Library", to: "Hand" } },
      { type: "CardDrawn", data: { object_id: 8, player_id: 0, nth_in_turn: 1, nth_in_step: 1 } },
    ]);
    expect(optStep.effects[0].drawFlight).toBeDefined();
    expect(optStep.effects[0].drawSound).toBe(true);
  });

  it("keeps one flight and cue for a local draw with full events and matching counts", () => {
    const players = buildPlayers([0, 1]);
    players[1].library = [88, 89];
    const pre = buildGameState({ players });
    const post = { ...pre, players: [players[0], { ...players[1], hand: [88], library: [89] }] };
    const effects = normalizeEvents(disclosedDraw(1, 88), { preEventState: pre, postEventState: post })
      .flatMap(({ effects }) => effects);
    expect(effects.filter(({ drawFlight }) => drawFlight).map(({ event }) => event.type)).toEqual(["ZoneChanged"]);
    expect(effects.filter(({ drawSound, event }) => drawSound || event.type === "CardDrawn")).toHaveLength(1);
  });

  it("flies each of an opponent's counted draws from the engine's count, one flight per count", () => {
    // CR 121.2: Divination ("Draw two cards.") reaches the opponent as two face-down library-to-hand
    // moves, each followed by the count-only marker the engine sends instead of the card.
    const drawn = [101, 102, 103];
    const objects = buildObjectMap(...drawn.map((id) => buildGameObject({ id, owner: 1, zone: "Hand" })));
    const post = buildGameState({ objects, players: buildPlayers([0, 1]) });
    const counted = (ids: number[]): GameEvent[] => ids.flatMap((object_id): GameEvent[] => [
      { type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand" } },
      { type: "CardsDrawn", data: { player_id: 1, count: 1 } },
    ]);
    const flights = (ids: number[]) => normalizeEvents(counted(ids), { postEventState: post })
      .flatMap(({ effects }) => effects)
      .filter(({ drawFlight }) => drawFlight);
    const one = flights([101]);
    expect(one).toHaveLength(1);
    expect(one[0].drawSound).toBe(true);
    expect(one[0].drawFlight).toMatchObject({ ownerId: 1, slotIndex: 0, drawCount: 1 });
    const three = flights(drawn);
    expect(three.map(({ drawFlight }) => [drawFlight!.ownerId, drawFlight!.slotIndex, drawFlight!.drawCount]))
      .toEqual([[1, 0, 3], [1, 1, 3], [1, 2, 3]]);
    // The same move without the engine's count is a tutor's search, not a draw (CR 121.5).
    const tutor = normalizeEvents(counted(drawn).filter((event) => event.type === "ZoneChanged"), { postEventState: post })
      .flatMap(({ effects }) => effects);
    expect(tutor.some(({ drawFlight, drawSound }) => drawFlight || drawSound)).toBe(false);
  });

  describe("a draw reported to a viewer who may not see the hand: the count, with no move and no id", () => {
    // CR 400.2 + CR 121.2: the engine drops the library-to-hand move for such a viewer and sends one
    // `CardsDrawn { count: 1 }` per card (crates/engine/tests/integration/cr121_opponent_draw_projection.rs).
    const handOf = (hand: number[]) => {
      const players = buildPlayers([0, 1]);
      players[0] = { ...players[0], hand };
      return players;
    };
    const snapshots = (before: number[], after: number[]) => ({
      preEventState: buildGameState({ players: handOf(before) }),
      postEventState: buildGameState({
        objects: buildObjectMap(...after.map((id) => buildGameObject({ id, owner: 0, zone: "Hand" }))),
        players: handOf(after),
      }),
    });
    const counted: GameEvent = { type: "CardsDrawn", data: { player_id: 0, count: 1 } };
    const flights = (events: GameEvent[], options: ReturnType<typeof snapshots> | undefined) =>
      normalizeEvents(events, options).flatMap(({ effects }) => effects).filter(({ drawFlight }) => drawFlight);

    it("flies one card per count into the drawer's hand, the cards the hand gained (Divination)", () => {
      // The spell goes to the graveyard last (CR 608.2n), after both counts.
      const divination: GameEvent[] = [
        counted,
        counted,
        { type: "ZoneChanged", data: { object_id: 90, from: "Stack", to: "Graveyard" } },
      ];
      const drawn = flights(divination, snapshots([], [301, 302]));
      expect(drawn.map(({ event }) => event.type === "ZoneChanged" && event.data.object_id)).toEqual([301, 302]);
      expect(drawn.map(({ drawFlight }) => [drawFlight!.ownerId, drawFlight!.slotIndex, drawFlight!.drawCount]))
        .toEqual([[0, 0, 2], [0, 1, 2]]);
      expect(drawn.every(({ drawSound }) => drawSound)).toBe(true);
    });

    it("flies a card drawn again after it was shuffled away, from the slot the engine names (Timetwister)", () => {
      // An opponent with two cards in hand (301, 302) shuffles them into the library and
      // draws seven. Two of the seven are those same cards, so comparing hands finds only five new
      // ids; the count's `hand_slot` says which of the seven positions each draw filled.
      const post = [305, 301, 306, 302, 307, 303, 304];
      const wheel: GameEvent[] = post.map((_, hand_slot): GameEvent => ({
        type: "CardsDrawn",
        data: { player_id: 0, count: 1, hand_slot },
      }));
      const drawn = flights(wheel, snapshots([301, 302], post));
      expect(drawn.map(({ event }) => event.type === "ZoneChanged" && event.data.object_id)).toEqual(post);
      expect(drawn.map(({ drawFlight }) => drawFlight!.slotIndex)).toEqual([0, 1, 2, 3, 4, 5, 6]);
      // Without the slots (an older server) only the five cards the hand gained can be placed.
      const unslotted = post.map((): GameEvent => counted);
      expect(flights(unslotted, snapshots([301, 302], post))).toHaveLength(5);
    });

    it("flies none for a search: the hidden move and no count leave nothing to fly (Demonic Tutor)", () => {
      const tutor: GameEvent[] = [{ type: "ZoneChanged", data: { object_id: 91, from: "Stack", to: "Graveyard" } }];
      expect(flights(tutor, snapshots([], [303]))).toHaveLength(0);
    });

    it("skips a card another move put in the hand and flies the one the count adds", () => {
      // Season of Weaving's order (CR 608.2c): draw a card, then return each
      // nonland permanent. The returned card (501) lands last in the hand, so
      // only the exclusion of visible moves picks the drawn one (502).
      const drawThenBounce: GameEvent[] = [
        counted,
        { type: "ZoneChanged", data: { object_id: 501, from: "Battlefield", to: "Hand" } },
      ];
      const drawn = flights(drawThenBounce, snapshots([], [502, 501]));
      expect(drawn.map(({ event }) => event.type === "ZoneChanged" && event.data.object_id)).toEqual([502]);
    });

    it("places no card for a count that moves already reported (a local game)", () => {
      const reported: GameEvent[] = [
        { type: "ZoneChanged", data: { object_id: 601, from: "Library", to: "Hand" } },
        { type: "CardDrawn", data: { object_id: 601, player_id: 0, nth_in_turn: 1, nth_in_step: 1 } },
        counted,
      ];
      // 602 is in the hand with no reported move: it is not a draw the count adds.
      const drawn = flights(reported, snapshots([], [601, 602]));
      expect(drawn.map(({ event }) => event.type === "ZoneChanged" && event.data.object_id)).toEqual([601]);
    });

    it("flies nothing it cannot place: no snapshots, or a hand that gained no card", () => {
      expect(flights([counted], undefined)).toHaveLength(0);
      expect(flights([counted], snapshots([301], [301]))).toHaveLength(0);
    });
  });

  it("AttackersDeclared is non-visual and produces no steps", () => {
    const events: GameEvent[] = [
      { type: "AttackersDeclared", data: { attacker_ids: [1, 2], defending_player: 1 } },
    ];

    expect(normalizeEvents(events)).toEqual([]);
  });

  // CR 605.3b: a mana ability's activation is presented like the mana it adds
  // (non-visual, so no activation sound plays per land tap), while an ordinary
  // activation keeps its step — the one the activation SFX is scheduled from.
  it("skips mana-ability activations but keeps ordinary activations", () => {
    const mana: GameEvent = { type: "AbilityActivated", data: { player_id: 0, source_id: 1, kind: "Mana" } };
    const normal: GameEvent = { type: "AbilityActivated", data: { player_id: 0, source_id: 2, kind: "Normal" } };
    const legacy: GameEvent = { type: "AbilityActivated", data: { player_id: 0, source_id: 3 } };

    expect(normalizeEvents([mana])).toEqual([]);
    const steps = normalizeEvents([normal, legacy]);
    const activations = steps.flatMap((step) => step.effects.map(({ event }) => event));
    expect(activations).toEqual([normal, legacy]);
  });

  // The batch the engine reported for one tap of Llanowar Elves: nothing in it is
  // drawn or sounded, so no step may hold the card's turn back.
  it("gives a mana tap no step of its own", () => {
    const tap = [
      { type: "PermanentTapped", data: { object_id: 100 } },
      { type: "AbilityActivated", data: { player_id: 0, source_id: 100, kind: "Mana" } },
      { type: "ManaAdded", data: { player_id: 0, mana_type: "Green", source_id: 100, tap_state: "FromTap" } },
      { type: "ManaAbilityProduced", data: { player_id: 0, source_id: 100, produced: ["Green"] } },
      { type: "TappedForMana", data: { player_id: 0, source_id: 100, produced: ["Green"] } },
    ] as unknown as GameEvent[];

    expect(normalizeEvents(tap)).toEqual([]);
  });

  // Two Mana Confluences auto-tapped for one spell: each asks for 1 life of its own.
  it("keeps each source's life payment in its own beat", () => {
    const tap = (source_id: number, life: number) => [
      { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: { total: life } } },
      { type: "ManaAdded", data: { player_id: 0, mana_type: "Green", source_id, tap_state: "FromTap" } },
      { type: "ManaAbilityProduced", data: { player_id: 0, source_id, produced: ["Green"] } },
      { type: "TappedForMana", data: { player_id: 0, source_id, produced: ["Green"] } },
    ];

    const steps = normalizeEvents([...tap(1, 19), ...tap(2, 18)] as unknown as GameEvent[]);

    expect(steps.map((step) => step.effects.map(({ event }) => event))).toEqual([
      [expect.objectContaining({ type: "LifeChanged", data: expect.objectContaining({ new_total: { total: 19 } }) })],
      [expect.objectContaining({ type: "LifeChanged", data: expect.objectContaining({ new_total: { total: 18 } }) })],
    ]);
  });

  describe("turns", () => {
    it("lets transforms and turnings face up share one step", () => {
      const steps = normalizeEvents([
        { type: "Transformed", data: { object_id: 1 } },
        { type: "TurnedFaceUp", data: { object_id: 2 } },
        { type: "Transformed", data: { object_id: 3 } },
      ]);

      expect(steps).toHaveLength(1);
      expect(steps[0].effects).toHaveLength(3);
    });

    it.each(["Transformed", "TurnedFaceUp"] as const)("presents ten %s events in one step", (type) => {
      const events = Array.from({ length: 10 }, (_, id): GameEvent => ({ type, data: { object_id: id } }));
      const steps = normalizeEvents(events);

      expect(steps).toHaveLength(1);
      expect(steps[0].effects).toHaveLength(10);
      expect(steps[0].duration).toBe(steps[0].effects[0].duration);
    });
  });

  describe("Melded", () => {
    const melded: GameEvent = {
      type: "Melded",
      data: { object_id: 10, partner_id: 11, controller: 0 },
    };
    const meldSequence: GameEvent[] = [
      { type: "ZoneChanged", data: { object_id: 10, from: "Battlefield", to: "Exile" } },
      { type: "ZoneChanged", data: { object_id: 11, from: "Battlefield", to: "Exile" } },
      { type: "ZoneChanged", data: { object_id: 10, from: "Exile", to: "Battlefield" } },
      melded,
    ];

    it("plays the forge animation as its own step at the meld duration", () => {
      const steps = normalizeEvents([
        { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } },
        melded,
      ]);
      expect(steps).toHaveLength(2);
      expect(steps[1].effects.map((effect) => effect.event.type)).toEqual(["Melded"]);
      expect(steps[1].duration).toBe(EVENT_DURATIONS.Melded);
    });

    it("presents the pair's exile and entry moves through the forge animation alone", () => {
      const steps = normalizeEvents(meldSequence);
      expect(steps).toHaveLength(1);
      expect(steps[0].effects.map((effect) => effect.event.type)).toEqual(["Melded"]);
    });

    it("still animates unrelated zone moves in the same batch", () => {
      const unrelated: GameEvent = {
        type: "ZoneChanged",
        data: { object_id: 12, from: "Battlefield", to: "Graveyard" },
      };
      const steps = normalizeEvents([
        { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } },
        unrelated,
        ...meldSequence,
      ]);
      const animated = steps.flatMap((step) => step.effects.map((effect) => effect.event));
      expect(animated).toContainEqual(unrelated);
      expect(animated.filter((event) => event.type === "ZoneChanged")).toHaveLength(1);
    });

    it("presents redirected exile attempts through the forge animation alone", () => {
      const steps = normalizeEvents([
        { type: "ZoneChanged", data: { object_id: 10, from: "Battlefield", to: "Graveyard" } },
        { type: "ZoneChanged", data: { object_id: 11, from: "Battlefield", to: "Command" } },
        { type: "ZoneChanged", data: { object_id: 10, from: "Graveyard", to: "Battlefield" } },
        melded,
      ]);
      expect(steps).toHaveLength(1);
      expect(steps[0].effects.map((effect) => effect.event.type)).toEqual(["Melded"]);
    });

    describe("when the melded card is on the board before Melded is reported", () => {
      // Mishra, Claimed by Gix melds tapped and attacking: with two attack
      // targets the permanent is shown first and `Melded` follows the answer.
      const pair = (merged: boolean) => buildGameState({
        objects: buildObjectMap(
          buildGameObject({
            id: 10,
            zone: "Battlefield",
            ...(merged ? { merge_kind: "Meld" as const, merged_components: [10, 11] } : {}),
          }),
          buildGameObject({ id: 11, zone: "Battlefield" }),
        ),
        battlefield: merged ? [10] : [10, 11],
      });
      const exiles: GameEvent[] = meldSequence.slice(0, 2);
      const answer: GameEvent[] = [meldSequence[2], melded];
      const forged = (steps: ReturnType<typeof normalizeEvents>) =>
        steps.map((step) => step.effects.map(({ event }) => event));

      it("plays the forge with the update that brings the card", () => {
        const steps = normalizeEvents(exiles, { preEventState: pair(false), postEventState: pair(true) });

        expect(forged(steps)).toEqual([[melded]]);
        expect(steps[0].duration).toBe(EVENT_DURATIONS.Melded);
      });

      it("has no step for the later report or the delayed entry", () => {
        expect(normalizeEvents(answer, { preEventState: pair(true), postEventState: pair(true) })).toEqual([]);
      });

      it("forges once across both halves, and again when undone and remade", () => {
        const before = buildGameState({
          objects: buildObjectMap(
            buildGameObject({ id: 10, zone: "Battlefield", incarnation: 1 }),
            buildGameObject({ id: 11, zone: "Battlefield", incarnation: 1 }),
          ),
          battlefield: [10, 11],
        });
        const meldedState = (tapped: boolean) => buildGameState({
          objects: buildObjectMap(
            buildGameObject({
              id: 10, zone: "Battlefield", incarnation: 2, tapped, merge_kind: "Meld", merged_components: [10, 11],
            }),
            // Absorbed into the melded permanent: on the battlefield, in no zone list (CR 701.42a).
            buildGameObject({ id: 11, zone: "Battlefield", incarnation: 2 }),
          ),
          battlefield: [10],
        });
        // The pair enters tapped, before the question of what it attacks.
        const shown = meldedState(true);
        const answered = meldedState(true);
        const half = (events: GameEvent[], pre: typeof before, post: typeof before) =>
          forged(normalizeEvents(events, { preEventState: pre, postEventState: post }));

        expect(half(exiles, before, shown)).toEqual([[melded]]);
        expect(half(answer, shown, answered)).toEqual([]);
        // The undo takes the board back to the pair, with no events.
        expect(half([], answered, before)).toEqual([]);
        expect(half(exiles, before, shown)).toEqual([[melded]]);
        expect(half(answer, shown, answered)).toEqual([]);
      });

      it("leaves the moves visible when the meld is gone again, though it was there before", () => {
        const steps = normalizeEvents(meldSequence, { preEventState: pair(true), postEventState: pair(false) });
        const shown = steps.flatMap((step) => step.effects.map(({ event }) => event));

        expect(shown).toEqual(meldSequence.slice(0, 3));
      });

      it("leaves the pair's moves visible when no meld is there afterwards", () => {
        const steps = normalizeEvents(meldSequence, { preEventState: pair(false), postEventState: pair(false) });
        const shown = steps.flatMap((step) => step.effects.map(({ event }) => event));

        expect(shown).toEqual(meldSequence.slice(0, 3));
      });

      it("plays nothing on a reload at the question", () => {
        expect(normalizeEvents([], { preEventState: pair(false), postEventState: pair(true) })).toEqual([]);
      });

      it("forges once when the card and its report arrive together", () => {
        const steps = normalizeEvents(meldSequence, { preEventState: pair(false), postEventState: pair(true) });

        expect(forged(steps)).toEqual([[melded]]);
      });
    });

    it("still animates a component's moves that precede the meld sequence", () => {
      const earlierExile: GameEvent = {
        type: "ZoneChanged",
        data: { object_id: 11, from: "Hand", to: "Exile" },
      };
      const earlierReturn: GameEvent = {
        type: "ZoneChanged",
        data: { object_id: 11, from: "Exile", to: "Battlefield" },
      };
      const steps = normalizeEvents([earlierExile, earlierReturn, ...meldSequence]);
      const animated = steps.flatMap((step) => step.effects.map((effect) => effect.event));
      expect(animated.filter((event) => event.type === "ZoneChanged")).toEqual([
        earlierExile,
        earlierReturn,
      ]);
    });
  });

  it("SpellCast always starts a new step", () => {
    const events: GameEvent[] = [
      { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0].event.type).toBe("SpellCast");
    // The event's candidate stack-layout time; the presenter drops it when unshown.
    expect(steps[0].duration).toBe(340);
  });

  it("queues one board-flight step for a cancelled cast", () => {
    // Lightning Bolt — “Lightning Bolt deals 3 damage to any target.”
    // CR 734.1: an undone cast returns its card to its origin zone.
    const cancelled: GameEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: 20, returned_to: "Hand" },
    };

    const steps = normalizeEvents([cancelled]);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(1);
    expect(steps[0].effects[0].event).toBe(cancelled);
    // Presentation-only after the commit: the pacing drives the flight, never a wait.
    expect(steps[0].effects[0].boardFlightPacing).toBe(1);
    expect(steps[0].duration).toBe(0);
    expect(steps[0].effects[0].duration).toBe(0);
    expect(normalizeEvents([cancelled], { skipBoardMotion: true })).toEqual([{
      effects: [{ event: cancelled, duration: 0, boardFlightPacing: 0 }],
      duration: 0,
    }]);
  });

  it("DamageDealt: attacker and its blockers fight simultaneously (engagement grouping)", () => {
    // Attacker 1 hits blocker 2; blocker 2 hits attacker 1 back
    const events: GameEvent[] = [
      { type: "DamageDealt", data: { source_id: 1, target: { Object: 2 }, amount: 3, is_combat: false } },
      { type: "DamageDealt", data: { source_id: 2, target: { Object: 1 }, amount: 2, is_combat: false } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(2);
  });

  it("DamageDealt: each attacker's engagement is a separate step", () => {
    // Attacker 1 hits blocker 2; unrelated attacker 4 hits player
    const events: GameEvent[] = [
      { type: "DamageDealt", data: { source_id: 1, target: { Object: 2 }, amount: 3, is_combat: false } },
      { type: "DamageDealt", data: { source_id: 4, target: { Player: 0 }, amount: 5, is_combat: false } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(2);
    expect(steps[0].effects[0].event.type).toBe("DamageDealt");
    expect(steps[1].effects[0].event.type).toBe("DamageDealt");
  });

  it("DamageDealt: each blocker in a cluster gets its own sequential step", () => {
    // Attacker 1 deals damage to blockers 2 and 3 — each blocker fight is separate.
    // Bidirectional pairing only groups A↔B1 and A↔B2; two unidirectional hits from
    // the same attacker are distinct engagements.
    const events: GameEvent[] = [
      { type: "DamageDealt", data: { source_id: 1, target: { Object: 2 }, amount: 2, is_combat: false } },
      { type: "DamageDealt", data: { source_id: 1, target: { Object: 3 }, amount: 1, is_combat: false } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(2);
    expect(steps[0].effects).toHaveLength(1);
    expect(steps[1].effects).toHaveLength(1);
  });

  it("DamageDealt: engine emission order (attackers then blockers) produces correct pair steps", () => {
    // Engine emits all attacker assignments before blocker assignments.
    // Expected: step 1 = {1→2, 2→1}, step 2 = {1→3, 3→1}
    const events: GameEvent[] = [
      { type: "DamageDealt", data: { source_id: 1, target: { Object: 2 }, amount: 2, is_combat: false } },
      { type: "DamageDealt", data: { source_id: 1, target: { Object: 3 }, amount: 1, is_combat: false } },
      { type: "DamageDealt", data: { source_id: 2, target: { Object: 1 }, amount: 2, is_combat: false } },
      { type: "DamageDealt", data: { source_id: 3, target: { Object: 1 }, amount: 1, is_combat: false } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(2);
    expect(steps[0].effects).toHaveLength(2); // 1→2 and 2→1
    expect(steps[1].effects).toHaveLength(2); // 1→3 and 3→1
  });

  it("consecutive CreatureDestroyed events group into one step (board wipe)", () => {
    const events: GameEvent[] = [
      { type: "CreatureDestroyed", data: { object_id: 1, source_id: null } },
      { type: "CreatureDestroyed", data: { object_id: 2, source_id: null } },
      { type: "CreatureDestroyed", data: { object_id: 3, source_id: null } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(3);
    expect(steps[0].duration).toBe(400);
  });

  it("V15-4: a board wipe in the engine's order, each move before its destruction, plays as one step", () => {
    const events: GameEvent[] = [1, 2, 3].flatMap((object_id): GameEvent[] => [
      { type: "ZoneChanged", data: { object_id, from: "Battlefield", to: "Graveyard" } },
      { type: "CreatureDestroyed", data: { object_id, source_id: 9 } },
    ]);

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(6);
    expect(steps[0].duration).toBe(400);
  });

  it("V15-4: a destruction and its move do not join a step that holds anything else", () => {
    const events: GameEvent[] = [
      { type: "LifeChanged", data: { player_id: 0, amount: -2 } },
      { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Graveyard" } },
      { type: "CreatureDestroyed", data: { object_id: 1, source_id: null } },
    ];

    const steps = normalizeEvents(events);
    expect(steps.map((step) => step.effects.map((effect) => effect.event.type))).toEqual([
      ["LifeChanged"],
      ["ZoneChanged", "CreatureDestroyed"],
    ]);
  });

  it("V16-9: a destruction's move stays with it, across non-visual events, wherever a replacement sent it", () => {
    const events: GameEvent[] = [
      { type: "EffectResolved", data: { kind: "DealDamage", source_id: 9 } },
      { type: "ZoneChanged", data: { object_id: 9, from: "Stack", to: "Graveyard" } },
      { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Exile" } },
      { type: "ReplacementApplied", data: { source_id: 5, event_type: "ZoneChange" } },
      { type: "CreatureDestroyed", data: { object_id: 1, source_id: null } },
      { type: "ZoneChanged", data: { object_id: 2, from: "Battlefield", to: "Graveyard" } },
      { type: "PermanentSacrificed", data: { object_id: 2, player_id: 0 } },
    ];

    const steps = normalizeEvents(events);
    expect(steps.map((step) => step.effects.map((effect) => effect.event.type))).toEqual([
      ["EffectResolved", "ZoneChanged"],
      ["ZoneChanged", "CreatureDestroyed"],
      ["ZoneChanged", "PermanentSacrificed"],
    ]);
  });

  it("fits the last quiet card in each stagger, but leaves explicitly covered moves on their own clocks", () => {
    const events: GameEvent[] = [
      { type: "ZoneChanged", data: { object_id: 9, from: "Battlefield", to: "Graveyard" } },
      { type: "CreatureDestroyed", data: { object_id: 9, source_id: null } },
      { type: "ZoneChanged", data: { object_id: 3, from: "Battlefield", to: "Graveyard" } },
      { type: "ZoneChanged", data: { object_id: 4, from: "Battlefield", to: "Graveyard" } },
      { type: "ZoneChanged", data: { object_id: 5, from: "Hand", to: "Exile" } },
      { type: "ZoneChanged", data: { object_id: 6, from: "Graveyard", to: "Exile" } },
    ];
    const steps = (style: "classic" | "webgl" | "instant") =>
      normalizeEvents(events, { quietRemovalPresentation: style, pacingMultipliers: { effects: 2, banners: 1, combat: 1 } });
    expect(steps("classic")[0].effects.map(({ duration }) => duration)).toEqual([800, 800, 800, 980, 800, 980]);
    expect(steps("classic")[0].duration).toBe(980);
    expect(steps("webgl")[0].duration).toBe(1300);
    expect(steps("instant")[0].effects.map(({ duration }) => duration)).toEqual([800, 800, 0, 0, 0, 0]);
  });

  it.each([9, 10, 40, 80])("starts the last of %i quiet exiles within 0.8 s and clears them in about 1.5 s", (count) => {
    const events: GameEvent[] = Array.from({ length: count }, (_, index) => ({
      type: "ZoneChanged", data: { object_id: 100 + index, from: "Battlefield", to: "Exile" },
    }));
    for (const style of ["classic", "webgl"] as const) {
      const [step] = normalizeEvents(events, { quietRemovalPresentation: style });
      const starts = step.effects.map(({ quietRemoval }) => quietRemoval!.staggerMs);
      const gap = count <= 9 ? 90 : 800 / (count - 1);
      starts.forEach((start, index) => expect(start).toBeCloseTo(index * gap));
      expect(starts.at(-1)).toBeLessThanOrEqual(800);
      expect(step.duration).toBeLessThanOrEqual(1500);
      // The effects pace scales the whole wave, cap included.
      const [slow] = normalizeEvents(events, { quietRemovalPresentation: style, pacingMultipliers: { effects: 2, banners: 1, combat: 1 } });
      expect(Math.abs(slow.duration - step.duration * 2)).toBeLessThanOrEqual(1);
    }
  });

  it("V17-5: a shuffle-back replacement stays in a run of destructions with its shuffle preserved", () => {
    const events: GameEvent[] = [
      { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Library" } },
      { type: "PlayerPerformedAction", data: { player_id: 0, action: "ShuffledLibrary" } },
      { type: "CreatureDestroyed", data: { object_id: 1, source_id: 9 } },
      { type: "ZoneChanged", data: { object_id: 2, from: "Battlefield", to: "Graveyard" } },
      { type: "CreatureDestroyed", data: { object_id: 2, source_id: 9 } },
    ];
    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map(({ event }) => event)).toEqual(events);
  });

  // A faced dilemma is one public action with two engine events: the
  // choice-time `PlayerPerformedAction { FaceDilemma }` matcher and the
  // placement-time `FaceDilemmaPlaced` narration. Neither is a board visual, so
  // neither may queue a 200 ms step; the visible events beside them keep theirs.
  it("a faced dilemma queues no step while its visible neighbors keep theirs", () => {
    const choiceMatcher: GameEvent = {
      type: "PlayerPerformedAction",
      data: { player_id: 0, action: "FaceDilemma" },
    };
    const placementNarration: GameEvent = {
      type: "FaceDilemmaPlaced",
      data: { player_id: 0 },
    };
    const spellCast: GameEvent = {
      type: "SpellCast",
      data: { card_id: 1, controller: 0, object_id: 1 },
    };
    const shuffledLibrary: GameEvent = {
      type: "PlayerPerformedAction",
      data: { player_id: 0, action: "ShuffledLibrary" },
    };

    expect(normalizeEvents([choiceMatcher, placementNarration])).toEqual([]);

    const steps = normalizeEvents([spellCast, choiceMatcher, placementNarration, shuffledLibrary]);
    expect(steps.map((step) => step.effects.map(({ event }) => event))).toEqual([
      [spellCast],
      [shuffledLibrary],
    ]);
  });

  it("ZoneChanged groups with preceding cause (SpellCast)", () => {
    const events: GameEvent[] = [
      { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } },
      { type: "ZoneChanged", data: { object_id: 1, from: "Stack", to: "Battlefield" } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(2);
    expect(steps[0].duration).toBe(340);
  });

  it.each(["Library", "Graveyard", "Exile", "Command"] as const)(
    "uses board pacing for a land played from %s only on its matching entry",
    (from) => {
      const entry = { type: "ZoneChanged", data: {
        object_id: 7, from, to: "Battlefield", record: { entered_incarnation: 3 },
      } } as const;
      const earlierEntry = { ...entry, data: { ...entry.data, record: { entered_incarnation: 1 } } };
      const leave = { type: "ZoneChanged", data: { object_id: 7, from: "Battlefield", to: from } } as const;
      const play = { type: "LandPlayed", data: { object_id: 7, from_zone: from, player_id: 0 } } as const;
      const object = buildGameObject({ id: 7, name: "Forest", zone: "Battlefield", incarnation: 3, played_from_zone: from });
      const effects = normalizeEvents([earlierEntry, leave, entry, play], {
        postEventState: buildGameState({ objects: { 7: object } }),
      }).flatMap((step) => step.effects);
      expect(effects.find((effect) => effect.event === earlierEntry)?.duration).toBe(EVENT_DURATIONS.ZoneChanged);
      expect(effects.find((effect) => effect.event === entry)?.duration).toBe(0);
    },
  );

  it("treats a land played from the graveyard as a board flight, not one an effect put onto the battlefield", () => {
    const event = { type: "ZoneChanged", data: {
      object_id: 7, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 3 },
    } } as const;
    const cardTypes: GameObject["card_types"] = { supertypes: [], core_types: ["Land"], subtypes: ["Forest"] };
    const played = buildGameObject({
      id: 7, name: "Forest", zone: "Battlefield", incarnation: 3, played_from_zone: "Graveyard", card_types: cardTypes,
    });
    const put = buildGameObject({
      id: 7, name: "Forest", zone: "Battlefield", incarnation: 3, card_types: cardTypes,
    });
    const playedEffects = normalizeEvents([event], {
      postEventState: buildGameState({ objects: { 7: played } }),
    })[0].effects;
    const putEffects = normalizeEvents([event], {
      postEventState: buildGameState({ objects: { 7: put } }),
    })[0].effects;

    expect(playedEffects[0].boardFlightPacing).toBe(1);
    expect(putEffects[0].boardFlightPacing).toBeUndefined();
  });

  it("does not add a quiet-removal beat before the last spell travels to exile", () => {
    const exile = { type: "ZoneChanged", data: { object_id: 1, from: "Stack", to: "Exile" } } as const;
    const before = buildGameState({ stack: [buildStackEntry({ id: 1 })] });
    const after = buildGameState({ stack: [] });
    const steps = normalizeEvents([exile], { preEventState: before, postEventState: after, quietRemovalPresentation: "classic" });
    expect(steps).toEqual([{
      effects: [{ event: exile, duration: 400, boardFlightPacing: 1, quietRemoval: null }],
      duration: 400,
    }]);
  });

  it("LifeChanged groups with concurrent DamageDealt step", () => {
    const events: GameEvent[] = [
      { type: "DamageDealt", data: { source_id: 1, target: { Player: 0 }, amount: 3, is_combat: false } },
      { type: "LifeChanged", data: { player_id: 0, amount: -3 } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(2);
  });

  it("TurnStarted creates its own step", () => {
    const events: GameEvent[] = [
      { type: "TurnStarted", data: { player_id: 0, turn_number: 1 } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0].event.type).toBe("TurnStarted");
  });

  it("ExtraTurnCreated is non-visual while TurnStarted remains visual", () => {
    const creation: GameEvent = {
      type: "ExtraTurnCreated",
      data: { player_id: 1, anchor: 0 },
    };
    const turnStarted: GameEvent = {
      type: "TurnStarted",
      data: { player_id: 1, turn_number: 2 },
    };

    expect(normalizeEvents([creation])).toEqual([]);
    const steps = normalizeEvents([creation, turnStarted]);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0].event.type).toBe("TurnStarted");
  });

  it.each<GameEvent>([
    { type: "ShortcutRepetition", data: { controller: 0, repetition: 3 } },
    { type: "ResolutionHalted", data: { involved: [4, 5] } },
  ])("$type is non-visual while the events around it keep their steps", (marker) => {
    const turnStarted: GameEvent = { type: "TurnStarted", data: { player_id: 1, turn_number: 2 } };

    expect(normalizeEvents([marker, marker])).toEqual([]);
    const steps = normalizeEvents([marker, turnStarted]);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0].event.type).toBe("TurnStarted");
  });

  it("BlockersDeclared is non-visual (no animation step)", () => {
    const events: GameEvent[] = [
      { type: "BlockersDeclared", data: { assignments: [[3, 1]] } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(0);
  });

  it("combat pacing scales combat-only step durations", () => {
    const events: GameEvent[] = [
      { type: "DamageDealt", data: { source_id: 1, target: { Player: 0 }, amount: 3, is_combat: false } },
      { type: "SpellCast", data: { card_id: 9, controller: 0, object_id: 9 } },
    ];

    const steps = normalizeEvents(events, {
      pacingMultipliers: { effects: 1.0, combat: 1.75, banners: 1.0 },
    });
    expect(steps).toHaveLength(2);
    expect(steps[0].duration).toBeGreaterThan(EVENT_DURATIONS.DamageDealt);
    expect(steps[1].duration).toBe(340);
  });

  it("does not derive a board flight's wait from stack counts or the effect list", () => {
    // Lightning Bolt — “Lightning Bolt deals 3 damage to any target.”
    // Opt — “Scry 1. Draw a card.”
    const boltOnStack = buildGameObject({
      id: 20, name: "Lightning Bolt", zone: "Stack", display_visible_to_viewer: true,
      card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    });
    const boltInHand = { ...boltOnStack, zone: "Hand" as const };
    const opt = buildGameObject({
      id: 21, name: "Opt", zone: "Stack", display_visible_to_viewer: true,
      card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    });
    const cast: GameEvent = { type: "SpellCast", data: { card_id: 20, controller: 0, object_id: 20 } };
    const firstCast = normalizeEvents([cast], {
      preEventState: buildGameState({ objects: { 20: boltInHand, 21: opt } }),
      postEventState: buildGameState({
        objects: { 20: boltOnStack, 21: opt },
        stack: [buildStackEntry({ id: 20, source_id: 20 })],
      }),
    });
    const stackedCast = normalizeEvents([cast], {
      preEventState: buildGameState({
        objects: { 20: boltInHand, 21: opt },
        stack: [buildStackEntry({ id: 21, source_id: 21 })],
      }),
      postEventState: buildGameState({
        objects: { 20: boltOnStack, 21: opt },
        stack: [buildStackEntry({ id: 21, source_id: 21 }), buildStackEntry({ id: 20, source_id: 20 })],
      }),
    });
    expect(firstCast[0].effects[0].boardFlightPacing).toBe(1);
    expect(firstCast[0].duration).toBe(340);
    expect(stackedCast[0].duration).toBe(340);

    const exit: GameEvent = { type: "ZoneChanged", data: { object_id: 20, from: "Stack", to: "Exile" } };
    const lastExit = normalizeEvents([exit], {
      preEventState: buildGameState({
        objects: { 20: boltOnStack, 21: opt },
        stack: [buildStackEntry({ id: 20, source_id: 20 })],
      }),
      postEventState: buildGameState({
        objects: { 20: { ...boltOnStack, zone: "Exile" }, 21: opt },
      }),
      quietRemovalPresentation: "classic",
    });
    const middleExit = normalizeEvents([exit], {
      preEventState: buildGameState({
        objects: { 20: boltOnStack, 21: opt },
        stack: [buildStackEntry({ id: 21, source_id: 21 }), buildStackEntry({ id: 20, source_id: 20 })],
      }),
      postEventState: buildGameState({
        objects: { 20: { ...boltOnStack, zone: "Exile" }, 21: opt },
        stack: [buildStackEntry({ id: 21, source_id: 21 })],
      }),
      quietRemovalPresentation: "classic",
    });
    expect(lastExit[0].effects[0].duration).toBe(400);
    expect(middleExit[0].effects[0].duration).toBe(400);
  });

  it("step duration equals max of effect durations", () => {
    // The 400 ms generic ZoneChanged cue keeps main's duration.
    const events: GameEvent[] = [
      { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } },
      { type: "ZoneChanged", data: { object_id: 1, from: "Hand", to: "Stack" } },
    ];

    const steps = normalizeEvents(events);
    expect(steps[0].duration).toBe(400);
  });

  it("consecutive PermanentSacrificed events group into one step", () => {
    const events: GameEvent[] = [
      { type: "PermanentSacrificed", data: { object_id: 1, player_id: 0 } },
      { type: "PermanentSacrificed", data: { object_id: 2, player_id: 0 } },
    ];

    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(2);
  });

  it("collapses large token creation runs into one animation step", () => {
    const tokenIds = Array.from({ length: GROUPED_TOKEN_CREATION_THRESHOLD + 1 }, (_, i) => i + 1);
    const steps = normalizeEvents(tokenIds.flatMap(tokenEtbPair));

    expect(steps).toHaveLength(1);
    expect(steps[0].duration).toBe(EVENT_DURATIONS.TokenCreated);
    expect(steps[0].effects.filter((effect) => effect.event.type === "TokenCreated")).toHaveLength(
      GROUPED_TOKEN_CREATION_THRESHOLD,
    );
  });

  it("keeps small token creation runs uncollapsed", () => {
    const tokenIds = Array.from({ length: GROUPED_TOKEN_CREATION_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents(tokenIds.flatMap(tokenEtbPair));

    expect(steps.length).toBeGreaterThan(1);
    expect(steps.some((step) => (
      step.effects.filter((effect) => effect.event.type === "TokenCreated").length > 1
    ))).toBe(false);
  });

  it("collapses large same-event runs into a bounded animation sample", () => {
    const objectIds = Array.from({ length: GROUPED_TOKEN_CREATION_THRESHOLD + 1 }, (_, i) => i + 1);
    const steps = normalizeEvents(objectIds.map(counterAdded));

    expect(steps).toHaveLength(1);
    expect(steps[0].duration).toBe(EVENT_DURATIONS.CounterAdded);
    expect(steps[0].effects).toHaveLength(GROUPED_TOKEN_CREATION_THRESHOLD);
    expect(steps[0].effects.every((effect) => effect.event.type === "CounterAdded")).toBe(true);
  });

  it("handles mixed event sequence correctly", () => {
    const events: GameEvent[] = [
      { type: "PriorityPassed", data: { player_id: 0 } },
      { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } },
      { type: "ZoneChanged", data: { object_id: 1, from: "Hand", to: "Stack" } },
      { type: "PriorityPassed", data: { player_id: 1 } },
      // Attacker 1 hits blockers 2 and 3 — each is a separate sequential step
      { type: "DamageDealt", data: { source_id: 1, target: { Object: 2 }, amount: 3, is_combat: false } },
      { type: "DamageDealt", data: { source_id: 1, target: { Object: 3 }, amount: 2, is_combat: false } },
      { type: "LifeChanged", data: { player_id: 1, amount: -5 } },
      { type: "CreatureDestroyed", data: { object_id: 2, source_id: null } },
      { type: "CreatureDestroyed", data: { object_id: 3, source_id: null } },
    ];

    const steps = normalizeEvents(events);
    // Step 1: SpellCast + ZoneChanged
    // Step 2: DamageDealt 1→2
    // Step 3: DamageDealt 1→3 + LifeChanged (merges into last step)
    // Step 4: CreatureDestroyed x2
    expect(steps).toHaveLength(4);
    expect(steps[0].effects).toHaveLength(2);
    expect(steps[1].effects).toHaveLength(1);
    expect(steps[2].effects).toHaveLength(2);
    expect(steps[3].effects).toHaveLength(2);
  });

  it("skips StackPushed, StackResolved, and ReplacementApplied", () => {
    const events: GameEvent[] = [
      { type: "StackPushed", data: { object_id: 1 } },
      { type: "StackResolved", data: { object_id: 1 } },
      { type: "ReplacementApplied", data: { source_id: 1, event_type: "draw" } },
    ];

    expect(normalizeEvents(events)).toEqual([]);
  });

  describe("spell announcements", () => {
    const spell = buildStackEntry({ id: 7, source_id: 7 });
    const ability = buildStackEntry({
      id: 8,
      source_id: 3,
      kind: { type: "ActivatedAbility", data: { source_id: 3, ability: { targets: [] } } },
    } as Partial<StackEntry>);
    const pushed = (objectId: number): GameEvent => ({ type: "StackPushed", data: { object_id: objectId } });
    const cast: GameEvent = { type: "SpellCast", data: { card_id: 7, controller: 0, object_id: 7 } };
    const paused = {
      stack: [spell, ability],
      has_pending_cast: true,
      derived: {
        stack_entry_details: {
          "7": { source_name: "Lightning Bolt", kind_label: "Spell", is_pending: true },
        },
      },
    };

    it("V7-3: a spell whose cast pauses after its announcement gets a step of its own", () => {
      const steps = normalizeEvents([pushed(7)], { announcementState: paused });

      expect(steps).toHaveLength(1);
      expect(steps[0].effects.map((effect) => effect.event)).toEqual([pushed(7)]);
    });

    it("V7-3: an Assist pause still announces its spell: the engine's is_pending mark decides, not has_pending_cast", () => {
      // Assist parks the spell in state.pending_cast, which has_pending_cast does not cover.
      const steps = normalizeEvents([pushed(7)], { announcementState: { ...paused, has_pending_cast: false } });

      expect(steps).toHaveLength(1);
      expect(steps[0].effects.map((effect) => effect.event)).toEqual([pushed(7)]);
    });

    it("V7-3: an announcement is skipped once cast in the same batch, for an ability, with no pending cast, or without flights", () => {
      expect(normalizeEvents([pushed(7), cast], { announcementState: paused }).flatMap((step) => step.effects))
        .toEqual([expect.objectContaining({ event: cast })]);
      expect(normalizeEvents([pushed(8)], { announcementState: paused })).toEqual([]);
      expect(normalizeEvents([pushed(7)], { announcementState: { ...paused, derived: { stack_entry_details: {
        "7": { source_name: "Lightning Bolt", kind_label: "Spell", is_pending: false },
      } } } })).toEqual([]);
      expect(normalizeEvents([pushed(7)], { announcementState: null })).toEqual([]);
    });
  });

  it("groups large aggregate combat damage and each hit's loss into one flurry step", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events = [
      ...sources.flatMap((sourceId) => [damageLoss(sourceId), combatPlayerDamage(sourceId)]),
      combatAggregate(sources),
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(expectGroupedFlurry(steps[0].effects[0].event).data.hit_count).toBe(sources.length);
    expect(steps[0].effects[1]).toMatchObject({
      event: { type: "LifeChanged", data: { player_id: 0, amount: -sources.length } },
      displayOnly: true,
    });
  });

  it("carries the last engine-reported total on a collapsed run's synthesized life change", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    // One engine event per hit, each reporting the total it left the player on.
    const events = [
      ...sources.flatMap((sourceId, hit) => [
        damageLoss(sourceId, 0, -1, 20 - hit - 1),
        combatPlayerDamage(sourceId),
      ]),
      combatAggregate(sources),
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    // The run collapses to one visible hit, so it must land on the total the LAST
    // consumed event reported — never a sum of amounts, and never the first total.
    expect(steps[0].effects[1]).toMatchObject({
      event: {
        type: "LifeChanged",
        data: { player_id: 0, amount: -sources.length, new_total: { total: 20 - sources.length } },
      },
      displayOnly: true,
    });
  });

  it.each([false, true])("retains chronological life provenance when using fallback grouping: %s", (fallback) => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, index) => index + 1);
    const events: GameEvent[] = sources.flatMap((sourceId, index) => [
      damageLoss(sourceId, 0, -1, 19 - index), combatPlayerDamage(sourceId),
    ]);
    events.push(fallback
      ? { type: "CombatDamageDealtToPlayer", data: { player_id: 0, total_damage: sources.length } }
      : combatAggregate(sources));
    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects[1]).toMatchObject({
      event: { type: "LifeChanged", data: { new_total: { total: 20 - sources.length } } },
      sourceEventOrder: sources.length * 2 - 2,
    });
  });

  it.each([false, true])("keeps the last hit's whole reading when grouping, fallback: %s", (fallback) => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, index) => index + 1);
    const reading = (hit: number) => ({
      total: 19 - hit,
      projection: {
        tier: "High" as const,
        bar: { starting: 20, filled: 19 - hit, layer: 0, layer_filled: 0, surplus: 0 },
      },
    });
    const events: GameEvent[] = sources.flatMap((sourceId, hit): GameEvent[] => [
      { type: "LifeChanged", data: { player_id: 0, amount: -1, new_total: reading(hit), damage_source: sourceId } },
      combatPlayerDamage(sourceId),
    ]);
    // The aggregate lists the sources in the reverse of the order they hit in.
    events.push(fallback
      ? { type: "CombatDamageDealtToPlayer", data: { player_id: 0, total_damage: sources.length } }
      : combatAggregate([...sources].reverse()));

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(expectLifeChanged(steps[0].effects[1].event).data.new_total).toEqual(reading(sources.length - 1));
    expect(steps[0].effects[1].sourceEventOrder).toBe(sources.length * 2 - 2);
  });

  it("leaves a collapsed run's synthesized total absent when no consumed event carried one", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events = [
      ...sources.flatMap((sourceId) => [damageLoss(sourceId), combatPlayerDamage(sourceId)]),
      combatAggregate(sources),
    ];

    const steps = normalizeEvents(events);

    expect(expectLifeChanged(steps[0].effects[1].event).data.new_total).toBeUndefined();
  });

  it("uses the final consumed event's absent total for a collapsed run", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events = [
      ...sources.flatMap((sourceId, hit) => [
        hit === sources.length - 1 ? damageLoss(sourceId) : damageLoss(sourceId, 0, -1, 20 - hit - 1),
        combatPlayerDamage(sourceId),
      ]),
      combatAggregate(sources),
    ];

    const steps = normalizeEvents(events);

    expect(expectLifeChanged(steps[0].effects[1].event).data.new_total).toBeUndefined();
  });

  it("groups aggregate combat damage when replacement effects change life-loss amount", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events = [
      ...sources.flatMap((sourceId) => [damageLoss(sourceId, 0, -2), combatPlayerDamage(sourceId)]),
      combatAggregate(sources),
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(expectLifeChanged(steps[0].effects[1].event).data.amount).toBe(-sources.length * 2);
  });

  it("groups large toxic combat damage through poison side effects", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents([
      ...sources.flatMap((sourceId) => [
        damageLoss(sourceId),
        poisonCounterChanged(),
        combatPlayerDamage(sourceId),
      ]),
      combatAggregate(sources),
    ]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map((effect) => effect.event.type)).toEqual([
      "GroupedDamageFlurry",
      "LifeChanged",
    ]);
    expect(expectLifeChanged(steps[0].effects[1].event).data.amount).toBe(-sources.length);
  });

  it("groups large infect combat damage without synthesizing life loss", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents([
      ...sources.flatMap((sourceId) => [
        poisonCounterChanged(),
        combatPlayerDamage(sourceId),
      ]),
      combatAggregate(sources),
    ]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map((effect) => effect.event.type)).toEqual(["GroupedDamageFlurry"]);
  });

  it("keeps same-player aggregate matching bounded to the current combat aggregate segment", () => {
    const firstSources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const secondSources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 101);
    const events = [
      ...firstSources.flatMap((sourceId) => [damageLoss(sourceId), combatPlayerDamage(sourceId)]),
      combatAggregate(firstSources),
      ...secondSources.flatMap((sourceId) => [damageLoss(sourceId), combatPlayerDamage(sourceId)]),
      combatAggregate(secondSources),
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(2);
    expect(steps.map((step) => step.effects[0].event.type)).toEqual(["GroupedDamageFlurry", "GroupedDamageFlurry"]);
    expect(expectGroupedFlurry(steps[1].effects[0].event).data.source_ids).toEqual(secondSources);
  });

  it("groups aggregate combat damage without synthesizing life when no LifeChanged was consumed", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents([
      ...sources.map((sourceId) => combatPlayerDamage(sourceId)),
      combatAggregate(sources),
    ]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map((effect) => effect.event.type)).toEqual(["GroupedDamageFlurry"]);
  });

  it("ignores zero-damage aggregate source amounts when grouping", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events: GameEvent[] = [
      ...sources.map((sourceId) => combatPlayerDamage(sourceId)),
      {
        type: "CombatDamageDealtToPlayer",
        data: {
          player_id: 0,
          source_amounts: [[999, 0], ...sources.map((sourceId) => [sourceId, 1] as [number, number])],
          total_damage: sources.length,
        },
      },
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(expectGroupedFlurry(steps[0].effects[0].event).data.hit_count).toBe(sources.length);
    expect(expectGroupedFlurry(steps[0].effects[0].event).data.source_ids).toEqual(sources);
  });

  it("carries lifelink life gain into the grouped combat impact step", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents([
      ...sources.map((sourceId) => combatPlayerDamage(sourceId)),
      lifeChanged(1, sources.length),
      combatAggregate(sources),
    ]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map((effect) => effect.event.type)).toEqual([
      "GroupedDamageFlurry",
      "LifeChanged",
    ]);
    expect(steps[0].effects[1]).toMatchObject({
      event: { type: "LifeChanged", data: { player_id: 1, amount: sources.length } },
      displayOnly: true,
    });
  });

  it("does not fold unrelated earlier life gain into the grouped combat step", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents([
      lifeChanged(0, 3),
      ...sources.map((sourceId) => combatPlayerDamage(sourceId)),
      combatAggregate(sources),
    ]);

    expect(steps).toHaveLength(2);
    expect(steps[0].effects[0]).toMatchObject({
      event: { type: "LifeChanged", data: { player_id: 0, amount: 3 } },
    });
    expect(steps[1].effects.map((effect) => effect.event.type)).toEqual(["GroupedDamageFlurry"]);
  });

  it("defers unattributed lifelink gain until after consecutive grouped player aggregates", () => {
    const firstSources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const secondSources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 101);
    const steps = normalizeEvents([
      ...firstSources.map((sourceId) => combatPlayerDamage(sourceId, 0)),
      ...secondSources.map((sourceId) => combatPlayerDamage(sourceId, 2)),
      lifeChanged(1, firstSources.length + secondSources.length),
      combatAggregate(firstSources, 0),
      combatAggregate(secondSources, 2),
    ]);

    expect(steps).toHaveLength(3);
    expect(steps[0].effects[0].event.type).toBe("GroupedDamageFlurry");
    expect(expectGroupedFlurry(steps[0].effects[0].event).data.player_id).toBe(0);
    expect(steps[1].effects[0].event.type).toBe("GroupedDamageFlurry");
    expect(expectGroupedFlurry(steps[1].effects[0].event).data.player_id).toBe(2);
    expect(steps[2].effects[0]).toMatchObject({
      event: { type: "LifeChanged", data: { player_id: 1, amount: firstSources.length + secondSources.length } },
      displayOnly: true,
    });
  });

  it("does not consume non-loss life changes or synthesize life from aggregate total damage", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents([
      ...sources.map(() => lifeChanged(0, 2)),
      ...sources.map((sourceId) => combatPlayerDamage(sourceId)),
      combatAggregate(sources),
    ]);

    expect(steps).toHaveLength(2);
    expect(steps[0].effects).toHaveLength(GROUPED_COMBAT_DAMAGE_THRESHOLD);
    expect(steps[0].effects.every((effect) => effect.event.type === "LifeChanged")).toBe(true);
    const grouped = steps[steps.length - 1];
    expect(grouped.effects.map((effect) => effect.event.type)).toEqual(["GroupedDamageFlurry"]);
  });

  it("aborts aggregate grouping when the aggregate cannot match every source amount", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events = [
      ...sources.slice(1).map((sourceId) => combatPlayerDamage(sourceId)),
      combatAggregate(sources),
    ];

    const steps = normalizeEvents(events);

    expect(steps.some((step) => step.effects[0].event.type === "GroupedDamageFlurry")).toBe(false);
    expect(steps).toHaveLength(GROUPED_COMBAT_DAMAGE_THRESHOLD - 1);
  });

  it("does not fall back to adjacent grouping inside a failed aggregate segment", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD + 1 }, (_, i) => i + 1);
    const events = [
      ...sources.slice(1).map((sourceId) => combatPlayerDamage(sourceId)),
      combatAggregate(sources),
    ];

    const steps = normalizeEvents(events);

    expect(steps.some((step) => step.effects[0].event.type === "GroupedDamageFlurry")).toBe(false);
    expect(steps).toHaveLength(GROUPED_COMBAT_DAMAGE_THRESHOLD);
  });

  it("falls back to adjacent-run grouping when aggregate source amounts are missing", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events: GameEvent[] = [
      ...sources.flatMap((sourceId) => [damageLoss(sourceId), combatPlayerDamage(sourceId)]),
      { type: "CombatDamageDealtToPlayer", data: { player_id: 0, total_damage: sources.length } },
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0].event.type).toBe("GroupedDamageFlurry");
  });

  it("falls back when replacement effects change life-loss amount", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events: GameEvent[] = [
      ...sources.flatMap((sourceId) => [damageLoss(sourceId, 0, -2), combatPlayerDamage(sourceId)]),
      { type: "CombatDamageDealtToPlayer", data: { player_id: 0, total_damage: sources.length } },
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(expectLifeChanged(steps[0].effects[1].event).data.amount).toBe(-sources.length * 2);
  });

  it("falls back with post-damage lifelink gain when aggregate source amounts are missing", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events: GameEvent[] = [
      ...sources.map((sourceId) => combatPlayerDamage(sourceId)),
      lifeChanged(1, sources.length),
      { type: "CombatDamageDealtToPlayer", data: { player_id: 0, total_damage: sources.length } },
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map((effect) => effect.event.type)).toEqual([
      "GroupedDamageFlurry",
      "LifeChanged",
    ]);
    expect(steps[0].effects[1]).toMatchObject({
      event: { type: "LifeChanged", data: { player_id: 1, amount: sources.length } },
      displayOnly: true,
    });
  });

  it("falls back through toxic poison side effects when aggregate source amounts are missing", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events: GameEvent[] = [
      ...sources.flatMap((sourceId) => [
        damageLoss(sourceId),
        poisonCounterChanged(),
        combatPlayerDamage(sourceId),
      ]),
      { type: "CombatDamageDealtToPlayer", data: { player_id: 0, total_damage: sources.length } },
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map((effect) => effect.event.type)).toEqual([
      "GroupedDamageFlurry",
      "LifeChanged",
    ]);
  });

  it("falls back through infect poison side effects without synthesizing life", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const events: GameEvent[] = [
      ...sources.flatMap((sourceId) => [
        poisonCounterChanged(),
        combatPlayerDamage(sourceId),
      ]),
      { type: "CombatDamageDealtToPlayer", data: { player_id: 0, total_damage: sources.length } },
    ];

    const steps = normalizeEvents(events);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map((effect) => effect.event.type)).toEqual(["GroupedDamageFlurry"]);
  });

  it("groups large adjacent combat player damage pairs without an aggregate", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents(sources.flatMap((sourceId) => [damageLoss(sourceId), combatPlayerDamage(sourceId)]));

    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0].event.type).toBe("GroupedDamageFlurry");
    expect(expectLifeChanged(steps[0].effects[1].event).data.amount).toBe(-sources.length);
  });

  it("keeps small combat player batches per attacker", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD - 1 }, (_, i) => i + 1);
    const steps = normalizeEvents(sources.map((sourceId) => combatPlayerDamage(sourceId)));

    expect(steps).toHaveLength(sources.length);
    expect(steps.every((step) => step.effects[0].event.type === "DamageDealt")).toBe(true);
  });

  it("does not group non-combat or object-target combat damage", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const nonCombat = normalizeEvents(
      sources.map((sourceId) => ({
        type: "DamageDealt",
        data: { source_id: sourceId, target: { Player: 0 }, amount: 1, is_combat: false },
      })),
    );
    const objectTarget = normalizeEvents(
      sources.map((sourceId) => ({
        type: "DamageDealt",
        data: { source_id: sourceId, target: { Object: 99 }, amount: 1, is_combat: true },
      })),
    );

    expect(nonCombat.some((step) => step.effects[0].event.type === "GroupedDamageFlurry")).toBe(false);
    expect(objectTarget.some((step) => step.effects[0].event.type === "GroupedDamageFlurry")).toBe(false);
  });

  it("uses capped combat-paced duration for grouped flurries", () => {
    const sources = Array.from({ length: 700 }, (_, i) => i + 1);
    const steps = normalizeEvents(sources.map((sourceId) => combatPlayerDamage(sourceId)), {
      pacingMultipliers: { effects: 1, combat: 1.5, banners: 1 },
    });

    expect(steps).toHaveLength(1);
    expect(steps[0].duration).toBe(GROUPED_COMBAT_DAMAGE_DURATION_MS * 1.5);
  });

  it("keeps grouped flurry duration at least as long as its impact delay", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents(sources.map((sourceId) => combatPlayerDamage(sourceId)), {
      pacingMultipliers: { effects: 1, combat: 0, banners: 1 },
    });

    expect(steps).toHaveLength(1);
    expect(steps[0].duration).toBe(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS);
  });
});

describe("a life loss joins only the hit the engine names it for", () => {
  it("keeps a loss that is no hit's out of the step of a hit right after it", () => {
    const steps = normalizeEvents([lifeChanged(1, -2), combatPlayerDamage(11, 1, 2)]);

    expect(steps.map((step) => step.effects.map((effect) => effect.event.type))).toEqual([
      ["LifeChanged"],
      ["DamageDealt"],
    ]);
  });

  it("a flurry that starts after a replaced result still carries that hit's loss", () => {
    const rest = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD - 1 }, (_, i) => i + 2);
    const steps = normalizeEvents([
      damageLoss(1, 1),
      { type: "ReplacementApplied", data: { source_id: 99, event_type: "AddCounter" } },
      poisonCounterChanged(1, 2),
      combatPlayerDamage(1, 1),
      ...rest.flatMap((sourceId) => [damageLoss(sourceId, 1), combatPlayerDamage(sourceId, 1)]),
    ]);

    expect(steps).toHaveLength(1);
    expect(expectGroupedFlurry(steps[0].effects[0].event).data.hit_count).toBe(GROUPED_COMBAT_DAMAGE_THRESHOLD);
    const changes = steps[0].effects.slice(1).map((effect) => expectLifeChanged(effect.event).data);
    expect(changes.map((change) => change.amount)).toEqual([-GROUPED_COMBAT_DAMAGE_THRESHOLD]);
    expect(changes[0].damage_source).toBeDefined();
  });
});

describe("settled P/T publication", () => {
  // Giant Growth: "Target creature gets +3/+3 until end of turn."
  // Shield Wall: "Creatures you control get +0/+2 until end of turn."
  // Infest: "All creatures get -2/-2 until end of turn."
  const glow = (id: number, kind: unknown = "BoundaryPresentation", incarnation: unknown = 0): GameEvent =>
    JSON.parse(JSON.stringify({ type: "PowerToughnessChanged", data: {
      object_id: id, kind, incarnation, power: 5, toughness: 5, power_delta: 3, toughness_delta: 3,
    } })) as GameEvent;

  it("groups only consecutive stamped boundary readings, never adopting a departure", () => {
    const steps = normalizeEvents([
      glow(1), glow(2), glow(3),
      { type: "ZoneChanged", data: { object_id: 4, from: "Battlefield", to: "Graveyard" } },
      glow(5), glow(6),
    ]);
    expect(steps.map(step => step.effects.map(effect => effect.event.type))).toEqual([
      ["PowerToughnessChanged", "PowerToughnessChanged", "PowerToughnessChanged"],
      ["ZoneChanged"], ["PowerToughnessChanged", "PowerToughnessChanged"],
    ]);
    expect(steps[0].duration).toBe(150);
  });

  it("keeps legacy/layer/missing/unsafe stamps nonvisual beside a valid zero epoch", () => {
    const legacy = JSON.parse(JSON.stringify(glow(1))) as GameEvent;
    if (legacy.type !== "PowerToughnessChanged") throw new Error("P/T fixture");
    Reflect.deleteProperty(legacy.data, "kind"); Reflect.deleteProperty(legacy.data, "incarnation");
    const missing = JSON.parse(JSON.stringify(glow(2))) as GameEvent;
    if (missing.type !== "PowerToughnessChanged") throw new Error("P/T fixture");
    Reflect.deleteProperty(missing.data, "incarnation");
    const steps = normalizeEvents([legacy, missing, glow(3, "LayerReevaluation"), glow(4, "BoundaryPresentation", -1),
      glow(5, "BoundaryPresentation", Number.MAX_SAFE_INTEGER + 1), glow(6)]);
    expect(steps.flatMap(step => step.effects.map(effect => effect.event))).toEqual([glow(6)]);
    expect(steps[0].duration).toBe(150);
  });
});

/** The gain CR 120.3f + CR 702.15b causes for `playerId`, named for the lifelink source whose
 *  damage caused it. */
function lifelinkGain(sourceId: number, amount: number, playerId = 0, newTotal?: number): GameEvent {
  const new_total = newTotal === undefined ? undefined : { total: newTotal };
  return { type: "LifeChanged", data: { player_id: playerId, amount, new_total, damage_source: sourceId } };
}

/** A combat hit on a creature, which no seat's loss follows. */
function creatureHit(sourceId: number, objectId: number, amount = 1): GameEvent {
  return { type: "DamageDealt", data: { source_id: sourceId, target: { Object: objectId }, amount, is_combat: true } };
}

function lifeChangesOf(step: AnimationStep) {
  return step.effects.flatMap(({ event }) => (event.type === "LifeChanged" ? [event.data] : []));
}

function gainsIn(steps: AnimationStep[]) {
  return steps.flatMap((step, stepIndex) =>
    lifeChangesOf(step).filter((change) => change.amount > 0).map((change) => ({ stepIndex, change })));
}

/** One defender's flurry: `sources` each hit `playerId` once for 1, and the batch's aggregate
 *  follows every hit and every gain (the order the engine reports, not a rule). */
function flurryHits(sources: number[], playerId: number): GameEvent[] {
  return sources.flatMap((sourceId) => [damageLoss(sourceId, playerId, -1), combatPlayerDamage(sourceId, playerId)]);
}

describe("a lifelink gain follows its own source's hits (CR 120.3f)", () => {
  // Child of Night: "Lifelink". Flying Men: "Flying". Both are seat 0's and attack seat 1;
  // Child of Night is declared first, so its hit is reported before Flying Men's, and the
  // engine reports its gain after both hits.
  const CHILD = 11;
  const FLYING_MEN = 12;
  const childAndFlyingMen = (gain: GameEvent): GameEvent[] => [
    damageLoss(CHILD, 1, -2, 18), combatPlayerDamage(CHILD, 1, 2),
    damageLoss(FLYING_MEN, 1, -1, 17), combatPlayerDamage(FLYING_MEN, 1, 1),
    gain,
    { type: "CombatDamageDealtToPlayer", data: { player_id: 1, source_amounts: [[CHILD, 2], [FLYING_MEN, 1]], total_damage: 3 } },
  ];

  it("C1: joins the step of its source's hit, not the last step", () => {
    const steps = normalizeEvents(childAndFlyingMen(lifelinkGain(CHILD, 2, 0, 22)));

    // Reach-guard: the two hits are separate steps, so the step choice is real.
    expect(steps).toHaveLength(2);
    expect(steps[0].effects.map(({ event }) => event.type)).toEqual(["DamageDealt", "LifeChanged", "LifeChanged"]);
    expect(steps[1].effects.map(({ event }) => event.type)).toEqual(["DamageDealt", "LifeChanged"]);
    expect(gainsIn(steps).map(({ stepIndex, change }) => [stepIndex, change.amount, change.damage_source]))
      .toEqual([[0, 2, CHILD]]);
  });

  it("C2: an unnamed gain still merges into the last step, as it always has", () => {
    const steps = normalizeEvents(childAndFlyingMen(lifeChanged(0, 2, 22)));

    expect(steps).toHaveLength(2);
    expect(steps.flatMap(lifeChangesOf)).toHaveLength(3);
    expect(gainsIn(steps).map(({ stepIndex, change }) => [stepIndex, change.amount])).toEqual([[1, 2]]);
  });

  describe("two defenders' flurries", () => {
    const seatOne = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const seatTwo = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 21);
    const hits = [...flurryHits(seatOne, 1), ...flurryHits(seatTwo, 2)];
    const aggregates = [combatAggregate(seatOne, 1), combatAggregate(seatTwo, 2)];
    const flurryPlayers = (steps: AnimationStep[]) =>
      steps.flatMap(({ effects }) => effects.flatMap(({ event }) => (event.type === "GroupedDamageFlurry" ? [event.data.player_id] : [])));

    it("C3a: a gain whose source is only in the second flurry follows only that flurry", () => {
      const steps = normalizeEvents([...hits, lifelinkGain(21, 2, 0, 22), ...aggregates]);

      // Reach-guard: both flurries exist, and the first holds no gain.
      expect(flurryPlayers(steps)).toEqual([1, 2]);
      expect(gainsIn(steps).map(({ stepIndex, change }) => [stepIndex, change.amount, change.damage_source]))
        .toEqual([[1, 2, 21]]);
      // The gain rides its flurry's own step (index 1, above), not a life-only step after it.
      expect(steps).toHaveLength(2);
      expect(steps[1].effects[0].event.type).toBe("GroupedDamageFlurry");
      expect(steps[0].effects.some(({ event }) => event.type === "LifeChanged" && event.data.amount > 0)).toBe(false);
    });

    it("C3b: two lifelink sources of one seat in two flurries stay two gains, each in its own flurry's step", () => {
      const steps = normalizeEvents([...hits, lifelinkGain(3, 2, 0, 22), lifelinkGain(25, 1, 0, 23), ...aggregates]);

      expect(flurryPlayers(steps)).toEqual([1, 2]);
      expect(steps).toHaveLength(2);
      expect(gainsIn(steps).map(({ stepIndex, change }) => [stepIndex, change.amount, change.damage_source]))
        .toEqual([[0, 2, 3], [1, 1, 25]]);
    });

    // Whip of Erebos ("Creatures you control have lifelink") and Rest in Peace ("If a card or token
    // would be put into a graveyard from anywhere, exile it instead."): seat 0's twelve Scute Swarm
    // copies hit seat 1, twelve hit seat 2, and three more hit Basri Ket (loyalty 3). Each planeswalker
    // hit removes a loyalty counter (CR 120.3c) before its damage is reported; all 27 lifelink gains
    // follow the hits (CR 702.15e), then the two per-player aggregates, then the state-based move of
    // Basri to exile (CR 704.5i).
    it("C3f: a planeswalker's exile follows both named-gain flurries of the whole combat report", () => {
      const BASRI_KET = 60;
      const atBasri = [41, 42, 43];
      const planeswalkerHits: GameEvent[] = atBasri.flatMap((source): GameEvent[] => [
        { type: "CounterRemoved", data: { object_id: BASRI_KET, counter_type: "loyalty", count: 1 } },
        creatureHit(source, BASRI_KET),
      ]);
      const sources = [...seatOne, ...seatTwo, ...atBasri];
      const steps = normalizeEvents([
        ...hits, ...planeswalkerHits,
        ...sources.map((source, i) => lifelinkGain(source, 1, 0, 21 + i)),
        ...aggregates,
        { type: "ZoneChanged", data: { object_id: BASRI_KET, from: "Battlefield", to: "Exile" } },
      ]);

      // Reach-guards: both flurries, all three planeswalker hits and all 27 gains are presented.
      expect(flurryPlayers(steps)).toEqual([1, 2]);
      const basriHits = steps.flatMap(({ effects }) => effects.filter(({ event }) =>
        event.type === "DamageDealt" && "Object" in event.data.target && event.data.target.Object === BASRI_KET));
      expect(basriHits).toHaveLength(3);
      const gains = gainsIn(steps);
      expect(gains.map(({ change }) => change.damage_source).sort((x, y) => x! - y!)).toEqual(sources);

      const typesOf = (step: AnimationStep) => step.effects.map(({ event }) => event.type);
      const flurryStep = (seat: number) => steps.findIndex(({ effects }) =>
        effects.some(({ event }) => event.type === "GroupedDamageFlurry" && event.data.player_id === seat));
      const stepsOfGains = (from: number[]) => new Set(gains
        .filter(({ change }) => from.includes(change.damage_source!)).map(({ stepIndex }) => stepIndex));
      const exile = steps.length - 1;
      expect(typesOf(steps[exile])).toEqual(["ZoneChanged"]);
      // Each grouped impact and its twelve gains, and every other gain, come before the exile.
      expect(flurryStep(2)).toBeLessThan(exile);
      expect(stepsOfGains(seatOne)).toEqual(new Set([flurryStep(1)]));
      expect(stepsOfGains(seatTwo)).toEqual(new Set([flurryStep(2)]));
      expect(Math.max(...gains.map(({ stepIndex }) => stepIndex))).toBeLessThan(exile);
    });

    it("C3e: an unnamed change keeps its own step after the last flurry while a named gain joins its flurry", () => {
      const steps = normalizeEvents([
        ...hits, lifelinkGain(3, 2, 0, 22), lifeChanged(0, 1, 23), ...aggregates,
      ]);

      expect(steps).toHaveLength(3);
      expect(gainsIn(steps).map(({ stepIndex, change }) => [stepIndex, change.amount, change.damage_source]))
        .toEqual([[0, 2, 3], [2, 1, undefined]]);
      expect(steps[2].effects.map(({ event }) => event.type)).toEqual(["LifeChanged"]);
    });

    it("C3b: two lifelink sources of one seat in one flurry are not netted into one gain", () => {
      const steps = normalizeEvents([
        ...flurryHits(seatOne, 1), lifelinkGain(3, 2, 0, 22), lifelinkGain(7, 1, 0, 23), combatAggregate(seatOne, 1),
      ]);

      expect(steps).toHaveLength(1);
      expect(gainsIn(steps).map(({ change }) => [change.amount, change.damage_source])).toEqual([[2, 3], [1, 7]]);
    });

    it("C3c: one source in both flurries is claimed once, by the last of them", () => {
      const both = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 22).concat(5);
      const steps = normalizeEvents([
        ...flurryHits(seatOne, 1), ...flurryHits(both, 2), lifelinkGain(5, 2, 0, 22),
        combatAggregate(seatOne, 1), combatAggregate(both, 2),
      ]);

      expect(flurryPlayers(steps)).toEqual([1, 2]);
      expect(gainsIn(steps).map(({ stepIndex, change }) => [stepIndex, change.damage_source])).toEqual([[1, 5]]);
    });

    it("C3d: a gain whose source no flurry presents is left to the main loop, not dropped", () => {
      const steps = normalizeEvents([...hits, lifelinkGain(99, 2, 0, 22), ...aggregates]);

      expect(gainsIn(steps).map(({ change }) => [change.amount, change.damage_source])).toEqual([[2, 99]]);
    });
  });

  it("C4: a named loss and a named gain of one source are told apart (self-aimed Archangel of Wrath)", () => {
    // Archangel of Wrath, kicked once, aimed at its own controller: -2, the damage, then +2.
    const loss = damageLoss(CHILD, 0, -2, 18);
    const hit = combatPlayerDamage(CHILD, 0, 2);
    const gain = lifelinkGain(CHILD, 2, 0, 20);

    expect(isLossOfHit(loss, hit)).toBe(true);
    expect(isLossOfHit(gain, hit)).toBe(false);
    expect(isGainOfSource(gain, hit)).toBe(true);
    expect(isGainOfSource(loss, hit)).toBe(false);
    // A gain pairs by source with a hit on ANY recipient, never by seat (a self-aimed
    // lifelink hit gains and loses on one seat).
    expect(isGainOfSource(gain, creatureHit(CHILD, 30))).toBe(true);
    expect(isGainOfSource(gain, combatPlayerDamage(FLYING_MEN, 0))).toBe(false);
    expect(isGainOfSource(lifeChanged(0, 2), hit)).toBe(false);

    const steps = normalizeEvents([loss, hit, gain]);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map(({ event }) => event.type)).toEqual(["DamageDealt", "LifeChanged", "LifeChanged"]);
  });

  it("C4b: a named amount-0 loss is still its hit's loss and joins that hit's step", () => {
    const hitOne = combatPlayerDamage(CHILD, 1, 1);
    const zeroLoss = damageLoss(FLYING_MEN, 1, 0, 19);
    const hitTwo = combatPlayerDamage(FLYING_MEN, 1, 2);

    expect(isLossOfHit(zeroLoss, hitTwo)).toBe(true);
    expect(isGainOfSource(zeroLoss, hitTwo)).toBe(false);

    const steps = normalizeEvents([damageLoss(CHILD, 1, -1, 19), hitOne, zeroLoss, hitTwo]);

    expect(steps).toHaveLength(2);
    expect(lifeChangesOf(steps[0]).map((change) => change.amount)).toEqual([-1]);
    expect(lifeChangesOf(steps[1]).map((change) => change.amount)).toEqual([0]);
  });

  it("C5: a gain of a source that hit a creature and a player follows the latest of its hits", () => {
    // Moldering Karok ("Trample, lifelink") blocked: lethal to the blocker, the rest to the player.
    const steps = normalizeEvents([
      creatureHit(CHILD, 30), combatPlayerDamage(CHILD, 1, 2), combatPlayerDamage(FLYING_MEN, 1, 1),
      lifelinkGain(CHILD, 3, 0, 23),
    ]);

    // Reach-guard: three hits, three steps.
    expect(steps).toHaveLength(3);
    expect(gainsIn(steps).map(({ stepIndex, change }) => [stepIndex, change.amount])).toEqual([[1, 3]]);
  });

  it("C6: a gain with no hit of its source in the batch keeps today's merge", () => {
    const steps = normalizeEvents([combatPlayerDamage(FLYING_MEN, 1, 1), lifelinkGain(CHILD, 2, 0, 22)]);

    // Reach-guard: the batch holds a hit, none of the gain's source.
    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map(({ event }) => event.type)).toEqual(["DamageDealt", "LifeChanged"]);
  });

  it("C6c: a resumed batch holding only the gain and the aggregate shows the gain once", () => {
    const steps = normalizeEvents([
      lifelinkGain(CHILD, 2, 0, 22),
      { type: "CombatDamageDealtToPlayer", data: { player_id: 1, source_amounts: [[CHILD, 2]], total_damage: 2 } },
    ]);

    expect(steps).toHaveLength(1);
    expect(gainsIn(steps).map(({ change }) => change.amount)).toEqual([2]);
  });

  it("C9: a named gain and a named loss on one seat are never netted in a collapsed run", () => {
    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 1);
    const steps = normalizeEvents([
      ...flurryHits(sources, 0), lifelinkGain(3, 1, 0, 9), lifeChanged(0, -2, 7), combatAggregate(sources, 0),
    ]);

    expect(steps).toHaveLength(1);
    // The hits' loss, the gain, and the loss no hit caused stay three changes.
    expect(lifeChangesOf(steps[0]).map((change) => [change.amount, change.damage_source]))
      .toEqual([[-GROUPED_COMBAT_DAMAGE_THRESHOLD, expect.any(Number)], [1, 3], [-2, undefined]]);
  });

  describe("C12: gains reported in order are presented in order", () => {
    // Seat 1 defends with Daybreak Chaplain (1/3, lifelink, id 21) and Vampire Nighthawk
    // (2/3, flying, lifelink, deathtouch, id 23). The Nighthawk blocks the FIRST attacker (31),
    // the Chaplain the SECOND (32). The engine reports both attackers' hits, then the blockers'
    // returns in blocker-id order (21, 23); each return joins its attacker's earlier step, so
    // the Chaplain's hits sit in a LATER step than the Nighthawk's. The gains come Chaplain
    // (+1, 21), then Nighthawk (+2, 23).
    const CHAPLAIN = 21;
    const NIGHTHAWK = 23;
    const FIRST_ATTACKER = 31;
    const SECOND_ATTACKER = 32;
    const combat = (chaplainSeat: number, nighthawkSeat: number): GameEvent[] => [
      creatureHit(FIRST_ATTACKER, NIGHTHAWK, 2), creatureHit(SECOND_ATTACKER, CHAPLAIN, 2),
      creatureHit(CHAPLAIN, SECOND_ATTACKER, 1), creatureHit(NIGHTHAWK, FIRST_ATTACKER, 2),
      lifelinkGain(CHAPLAIN, 1, chaplainSeat, 21), lifelinkGain(NIGHTHAWK, 2, nighthawkSeat, 23),
    ];

    it.each([
      ["one seat's total", 1, 1],
      ["two seats (which may share a Two-Headed Giant pool; no team data here)", 1, 2],
    ])("%s: the 21 reading is never presented after the 23 reading", (_name, chaplainSeat, nighthawkSeat) => {
      const steps = normalizeEvents(combat(chaplainSeat, nighthawkSeat));

      // Reach-guard: two combats, two steps, the Chaplain's hits in the later one.
      expect(steps).toHaveLength(2);
      const hitSteps = [CHAPLAIN, NIGHTHAWK].map((source) =>
        steps.findIndex((step) => step.effects.some(({ event }) => event.type === "DamageDealt" && event.data.source_id === source)));
      expect(hitSteps).toEqual([1, 0]);

      const gains = gainsIn(steps);
      expect(gains.map(({ change }) => change.new_total)).toEqual([{ total: 21 }, { total: 23 }]);
      expect(gains.map(({ stepIndex }) => stepIndex)).toEqual([1, 1]);
      // Each gain still follows its own source's hits: never before them.
      for (const { stepIndex, change } of gains) {
        expect(stepIndex).toBeGreaterThanOrEqual(hitSteps[change.damage_source === CHAPLAIN ? 0 : 1]);
      }
    });
  });

  describe("C13: a gain reserved for the flurry is not passed by a later gain", () => {
    // Seat 0 attacks seat 1 with Child of Night (2/1 lifelink, declared first), eleven Grizzly
    // Bears (2/2) and a Daybreak Chaplain (1/3 lifelink) that a blocking Grizzly Bears stops.
    // Twelve unblocked attackers collapse into one flurry that holds Child's gain; the engine
    // reports Child's gain (20 -> 22) before the Chaplain's (22 -> 23).
    const CHILD_OF_NIGHT = 11;
    const CHAPLAIN = 21;
    const BLOCKING_BEARS = 60;
    const unblocked = [CHILD_OF_NIGHT, ...Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD - 1 }, (_, i) => i + 41)];
    const combat = (childSeat: number, chaplainSeat: number, withAggregate = true): GameEvent[] => [
      ...unblocked.flatMap((sourceId) => [damageLoss(sourceId, 1, -2), combatPlayerDamage(sourceId, 1, 2)]),
      creatureHit(CHAPLAIN, BLOCKING_BEARS, 1), creatureHit(BLOCKING_BEARS, CHAPLAIN, 2),
      lifelinkGain(CHILD_OF_NIGHT, 2, childSeat, 22), lifelinkGain(CHAPLAIN, 1, chaplainSeat, 23),
      ...(withAggregate ? [combatAggregate(unblocked, 1, 2)] : []),
    ];
    const stepHolding = (steps: AnimationStep[], source: number, type: "GroupedDamageFlurry" | "DamageDealt") =>
      steps.findIndex((step) => step.effects.some(({ event }) =>
        event.type === type && (event.type === "GroupedDamageFlurry"
          ? event.data.source_ids.includes(source)
          : event.type === "DamageDealt" && event.data.source_id === source)));

    const withSides = (sides: number[][]) => gameStateFactory.withPlayers(0, 1, 2, 3).build({
      derived: { shared_life: sides.map((members) => ({ members, current: 20, starting: 20 })) },
    });
    it.each([
      ["one seat", 0, 0, undefined],
      ["two seats, pools unknown (no snapshot)", 0, 2, undefined],
      ["two seats on one Two-Headed Giant side", 0, 2, [[0, 2], [1, 3]]],
    ])("%s: the readings are presented 22 then 23, never 23 before 22", (_name, childSeat, chaplainSeat, sides) => {
      const steps = normalizeEvents(combat(childSeat, chaplainSeat), sides ? { preEventState: withSides(sides) } : undefined);

      // Reach-guard: the flurry and the blocked combat are different steps, and both gains exist.
      const flurryStep = stepHolding(steps, CHILD_OF_NIGHT, "GroupedDamageFlurry");
      const exchangeStep = stepHolding(steps, CHAPLAIN, "DamageDealt");
      expect(flurryStep).toBeGreaterThanOrEqual(0);
      expect(exchangeStep).toBeGreaterThanOrEqual(0);
      expect(flurryStep).not.toBe(exchangeStep);

      const presented = steps.flatMap(lifeChangesOf).filter((change) => change.amount > 0);
      expect(presented.map((change) => change.new_total)).toEqual([{ total: 22 }, { total: 23 }]);

      // Each gain still follows its own source's hits.
      const stepOf = (source: number) => steps.findIndex((step) =>
        lifeChangesOf(step).some((change) => change.amount > 0 && change.damage_source === source));
      expect(stepOf(CHILD_OF_NIGHT)).toBeGreaterThanOrEqual(flurryStep);
      expect(stepOf(CHAPLAIN)).toBeGreaterThanOrEqual(exchangeStep);
    });

    it("two seats on no shared side keep each gain with its own source's hits, whatever the order", () => {
      // Seats 0 and 2 are independent (Two-Headed Giant sides [[0,1],[2,3]] join neither pair of
      // gaining seats), so the Chaplain's earlier-presented exchange is no floor for Child's gain.
      const steps = normalizeEvents(combat(0, 2), { preEventState: withSides([[0, 1], [2, 3]]) });

      const flurryStep = stepHolding(steps, CHILD_OF_NIGHT, "GroupedDamageFlurry");
      const exchangeStep = stepHolding(steps, CHAPLAIN, "DamageDealt");
      expect(flurryStep).toBeGreaterThanOrEqual(0);
      expect(exchangeStep).toBeGreaterThanOrEqual(0);
      const stepOf = (source: number) => steps.findIndex((step) =>
        lifeChangesOf(step).some((change) => change.amount > 0 && change.damage_source === source));
      expect(stepOf(CHILD_OF_NIGHT)).toBe(flurryStep);
      expect(stepOf(CHAPLAIN)).toBe(exchangeStep);
    });

    it("keeps the same order when the flurry is a fallback with no aggregate reported", () => {
      const steps = normalizeEvents(combat(0, 0, false));

      const presented = steps.flatMap(lifeChangesOf).filter((change) => change.amount > 0);
      expect(presented.map((change) => change.new_total)).toEqual([{ total: 22 }, { total: 23 }]);
    });
  });

  describe("C14: a gain is held behind the loss of a seat that shares its life pool (CR 810.9)", () => {
    // Four seats. Seat 0's Child of Night (2/1 lifelink) hits seat 1 and seat 3's Flying Men
    // (1/1 flying) hits seat 2, so the engine reports Child's hit loss, then seat 2's loss,
    // then Child's gain on seat 0. The gain joins Child's hit step, which is before the step
    // that shows seat 2's loss. If seats 0 and 2 share one pool (Two-Headed Giant) that loss
    // lowered the total the gain builds on, so the loss is shown first; if they do not, it is not.
    const events = (): GameEvent[] => [
      damageLoss(CHILD, 1, -2, 18), combatPlayerDamage(CHILD, 1, 2),
      damageLoss(FLYING_MEN, 2, -1, 19), combatPlayerDamage(FLYING_MEN, 2, 1),
      lifelinkGain(CHILD, 2, 0, 21),
    ];
    const withSides = (sides: number[][]) => gameStateFactory.withPlayers(0, 1, 2, 3).build({
      derived: { shared_life: sides.map((members) => ({ members, current: 20, starting: 20 })) },
    });
    const gainStep = (steps: AnimationStep[]) => gainsIn(steps).map(({ stepIndex }) => stepIndex);

    it("moves the gain behind a teammate's loss when seats 0 and 2 share a pool", () => {
      const steps = normalizeEvents(events(), { preEventState: withSides([[0, 2], [1, 3]]) });

      expect(steps).toHaveLength(2);
      expect(gainStep(steps)).toEqual([1]);
    });

    it("leaves the gain with its source's hit when the other seat shares no pool with it", () => {
      const steps = normalizeEvents(events(), { preEventState: withSides([[0, 1], [2, 3]]) });

      expect(steps).toHaveLength(2);
      expect(gainStep(steps)).toEqual([0]);
    });
  });

  it("C11: two gains of one source id on one seat both follow its hits, and net when collapsed", () => {
    const events = [combatPlayerDamage(CHILD, 1, 2), combatPlayerDamage(FLYING_MEN, 1, 1),
      lifelinkGain(CHILD, 2, 0, 22), lifelinkGain(CHILD, 3, 0, 25)];

    const steps = normalizeEvents(events);
    expect(gainsIn(steps).map(({ stepIndex, change }) => [stepIndex, change.amount])).toEqual([[0, 2], [0, 3]]);

    const sources = Array.from({ length: GROUPED_COMBAT_DAMAGE_THRESHOLD }, (_, i) => i + 11);
    const collapsed = normalizeEvents([
      ...flurryHits(sources, 1), lifelinkGain(CHILD, 2, 0, 22), lifelinkGain(CHILD, 3, 0, 25), combatAggregate(sources, 1),
    ]);
    expect(gainsIn(collapsed).map(({ change }) => [change.amount, change.damage_source])).toEqual([[5, CHILD]]);
  });
});
