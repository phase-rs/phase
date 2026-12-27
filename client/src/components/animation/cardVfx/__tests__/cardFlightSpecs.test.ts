import { describe, expect, it } from "vitest";

import type { GameEvent, GameObject, GameState, ManaColor, TargetRef, Zone } from "../../../../adapter/types.ts";
import { normalizeEvents } from "../../../../animation/eventNormalizer.ts";
import { presentationCancelEpoch } from "../../../../animation/presentationTail.ts";
import type { AnimationEvent } from "../../../../animation/types.ts";
import { buildObjectMap, gameObjectFactory } from "../../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildManaPaymentWaitingFor, buildPendingCast, buildPlayers, buildStackEntry } from "../../../../test/factories/gameStateFactory.ts";
import {
  cardFlightSpecFor,
  type CardFlightSpecContext,
  FLIGHT_BATCH_MAX,
} from "../cardFlightSpecs.ts";
import { cardVfxSpecFor } from "../cardVfxSpecs.ts";

const X = 7;

function stateWith(...objects: GameObject[]): GameState {
  return buildGameState({ objects: buildObjectMap(...objects) });
}

function visible(object: GameObject): GameObject {
  return { ...object, display_visible_to_viewer: true };
}

function hidden(object: GameObject): GameObject {
  return { ...object, display_visible_to_viewer: false };
}

const card = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1);

function context(
  pre: GameState | null,
  post: GameState | null,
  pace = 1,
  stepEvents: readonly AnimationEvent[] = [],
): CardFlightSpecContext {
  return { pre, post, pace, owningStepMs: 500, snapshotSeq: 1, stepEvents };
}

const spellCast: AnimationEvent = {
  type: "SpellCast",
  data: { card_id: X, controller: 0, object_id: X },
};

function zoneChanged(from: Zone, to: Zone): AnimationEvent {
  return { type: "ZoneChanged", data: { object_id: X, from, to } };
}

describe("cardFlightSpecFor", () => {
  it("takes each endpoint back from its snapshot and uses the hidden library's pile presentation", () => {
    const slate = { seat: 1, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } as const;
    const coral = { seat: 0, sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" } } as const;
    const pre = buildGameState({
      objects: buildObjectMap(hidden(card.inLibrary().build())),
      players: buildPlayers([{ id: 0, sleeve: coral.sleeve }, { id: 1, sleeve: slate.sleeve }]),
    });
    const post = buildGameState({
      objects: buildObjectMap(hidden(card.inHand().build())),
      players: buildPlayers([{ id: 0, sleeve: coral.sleeve }, 1]),
      card_back_seats: { [X]: 0 },
    });

    const draw = {
      type: "ZoneChanged",
      data: { object_id: X, from: "Library", to: "Hand", record: { library_pile_seat: 1 } },
    } as const;
    const tuck = {
      type: "ZoneChanged",
      data: { object_id: X, from: "Hand", to: "Library", record: { library_pile_seat: 1 } },
    } as const;
    expect(cardFlightSpecFor(tuck, context(post, pre))).toMatchObject({ startBack: coral, endBack: slate });
    expect(cardFlightSpecFor(draw, context(pre, post))).toMatchObject({ startBack: slate, endBack: coral });
    const shared = { ...pre, derived: { shared_piles: { library: 0 } } };
    const fromShared = cardFlightSpecFor(zoneChanged("Library", "Hand"), context(shared, post));
    expect(fromShared?.endBack).toEqual(coral);
    expect(fromShared?.startBack).toBeUndefined();
  });

  it("uses the engine's stack announcement pile key for a cast from a library", () => {
    const back = { seat: 1, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } as const;
    const pre = buildGameState({
      objects: buildObjectMap(hidden(card.inLibrary().build())),
      players: buildPlayers([0, { id: 1, sleeve: back.sleeve }]),
    });
    const post = buildGameState({
      objects: buildObjectMap(visible(card.params({ zone: "Stack" }).build())),
      derived: { stack_library_pile_seats: { [X]: 1 } },
    });
    expect(cardFlightSpecFor(spellCast, context(pre, post))?.startBack).toEqual(back);
  });

  it("V3-4a: a cast flies to the stack with the pre face at the start and the post face at the end", () => {
    const pre = stateWith(visible(card.inHand().build()));
    const post = stateWith(visible(card.params({ zone: "Stack" }).build()));

    const spec = cardFlightSpecFor(spellCast, context(pre, post));

    expect(spec).toMatchObject({ objectId: X, route: { from: "Hand", to: "Stack", ownerId: 0 }, pace: 1, owningStepMs: 500 });
    expect(spec?.startFace).toMatchObject({ objectId: X, cardName: "Llanowar Elves" });
    expect(spec?.endFace).toMatchObject({ objectId: X, cardName: "Llanowar Elves" });
  });

  it("V3-4b: a Stack→Battlefield move resolves to the battlefield", () => {
    const pre = stateWith(visible(card.params({ zone: "Stack" }).build()));
    const post = stateWith(visible(card.onBattlefield().build()));

    expect(cardFlightSpecFor(zoneChanged("Stack", "Battlefield"), context(pre, post))?.route)
      .toEqual({ from: "Stack", to: "Battlefield", ownerId: 0 });
  });

  it("V3-4c: a Stack→Graveyard move goes to the owner's pile, not the controller's", () => {
    const instant = gameObjectFactory.withId(X).instant().ownedBy(1).controlledBy(0);
    const pre = stateWith(visible(instant.params({ zone: "Stack" }).build()));
    const post = stateWith(visible(instant.inGraveyard().build()));

    expect(cardFlightSpecFor(zoneChanged("Stack", "Graveyard"), context(pre, post))?.route)
      .toEqual({ from: "Stack", to: "Graveyard", ownerId: 1 });
    // No post object means no owner to route by.
    expect(cardFlightSpecFor(zoneChanged("Stack", "Graveyard"), context(pre, stateWith()))).toBeNull();
  });

  it("a cancelled Lightning Bolt returns from the stack to its owner's hand", () => {
    // Lightning Bolt — “Lightning Bolt deals 3 damage to any target.”
    // CR 733.1: the undone cast returns the card to its origin zone.
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
    const pre = buildGameState({
      objects: buildObjectMap(visible(bolt.inHand().build())),
      stack: [buildStackEntry({ id: X, source_id: X })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: X }),
    });
    const post = stateWith(visible(bolt.inHand().build()));
    const cancelled: AnimationEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Hand" },
    };

    const spec = cardFlightSpecFor(cancelled, context(pre, post));
    expect(spec).toMatchObject({
      objectId: X,
      sourceId: X,
      route: { from: "Stack", to: "Hand", ownerId: 0 },
      pace: 1,
      delayMs: 0,
      returnsCancelledCast: true,
    });
    expect(spec?.startFace).toMatchObject({ cardName: "Lightning Bolt" });
    expect(spec?.endFace).toMatchObject({ cardName: "Lightning Bolt" });
  });

  it("an opponent's cancelled Lightning Bolt shows only that owner's sleeve back", () => {
    const coral = { seat: 0, sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" } } as const;
    const slate = { seat: 1, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } as const;
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant().ownedBy(1);
    const players = buildPlayers([{ id: 0, sleeve: coral.sleeve }, { id: 1, sleeve: slate.sleeve }]);
    const back = { players, card_back_seats: { [X]: 1 } };
    // CR 400.2: the viewer sees the opponent's hand card hidden; the engine's
    // SpellCastCancelled carries the spell's public ids and origin zone only.
    const pre = buildGameState({
      objects: buildObjectMap(hidden(bolt.inHand().build())),
      stack: [buildStackEntry({ id: X, source_id: X, controller: 1 })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: X }),
      ...back,
    });
    const post = buildGameState({
      objects: buildObjectMap(hidden(bolt.inHand().build())),
      ...back,
    });
    const cancelled: AnimationEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 1, object_id: X, returned_to: "Hand" },
    };

    const spec = cardFlightSpecFor(cancelled, context(pre, post));
    expect(spec).toMatchObject({
      route: { from: "Stack", to: "Hand", ownerId: 1 },
      startFace: null,
      endFace: null,
      endColors: null,
    });
    expect(spec?.startBack).toEqual(slate);
    expect(spec?.endBack).toEqual(slate);
    expect(JSON.stringify(spec)).not.toContain("Lightning Bolt");
  });

  it("a face-down cancelled cast shows only the owner's sleeve back", () => {
    const coral = { seat: 0, sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" } } as const;
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
    const players = buildPlayers([{ id: 0, sleeve: coral.sleeve }, 1]);
    const back = { players, card_back_seats: { [X]: 0 } };
    const pre = buildGameState({
      objects: buildObjectMap(visible(bolt.inHand().params({ face_down: true }).build())),
      stack: [buildStackEntry({ id: X, source_id: X })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: X }),
      ...back,
    });
    const post = buildGameState({
      objects: buildObjectMap(visible(bolt.inHand().params({ face_down: true }).build())),
      ...back,
    });
    const cancelled: AnimationEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Hand" },
    };

    const spec = cardFlightSpecFor(cancelled, context(pre, post));
    expect(spec).toMatchObject({
      route: { from: "Stack", to: "Hand", ownerId: 0 },
      startFace: null,
      endFace: null,
      endColors: null,
    });
    expect(spec?.startBack).toEqual(coral);
    expect(spec?.endBack).toEqual(coral);
    expect(JSON.stringify(spec)).not.toContain("Lightning Bolt");
  });

  it("a cancelled face-down Glacial Stalker keeps its back through the arrival for the caster and an opponent", () => {
    // Glacial Stalker — {5}{U} Creature — Elemental 4/5; “Morph {4}{U} (You may cast
    // this card face down as a 2/2 creature for {3}. Turn it face up any time for its
    // morph cost.)” Cast face down and cancelled at mana payment (CR 708.4 +
    // CR 733.1): the card returns to its owner's hand face up, but the flight never
    // shows that face.
    const coral = { seat: 0, sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" } } as const;
    const slate = { seat: 1, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } as const;
    const stalker = gameObjectFactory.withId(X).named("Glacial Stalker").creature(4, 5).ownedBy(0);
    const players = buildPlayers([{ id: 0, sleeve: coral.sleeve }, { id: 1, sleeve: slate.sleeve }]);
    const back = { players, card_back_seats: { [X]: 0 } };
    const cancelled: AnimationEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Hand" },
    };
    const onStack = (object: GameObject, visibility: (object: GameObject) => GameObject) => buildGameState({
      objects: buildObjectMap(visibility(object)),
      stack: [buildStackEntry({ id: X, source_id: X })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: X }),
      ...back,
    });
    const inHand = (object: GameObject, visibility: (object: GameObject) => GameObject) => buildGameState({
      objects: buildObjectMap(visibility(object)),
      ...back,
    });
    const faceDownOnStack = stalker.params({ zone: "Stack", face_down: true }).build();
    const faceUpInHand = stalker.inHand().build();

    // Caster: the stack object is visible to its controller with face_down set,
    // and the restored card in hand is visible and face up again.
    const forCaster = cardFlightSpecFor(cancelled, context(
      onStack(faceDownOnStack, visible),
      inHand(faceUpInHand, visible),
    ));
    expect(forCaster).toMatchObject({
      route: { from: "Stack", to: "Hand", ownerId: 0 },
      startFace: null,
      endFace: null,
      endColors: null,
    });
    expect(forCaster?.startBack).toEqual(coral);
    expect(forCaster?.endBack).toEqual(coral);
    expect(JSON.stringify(forCaster)).not.toContain("Glacial Stalker");

    // Opponent: neither state shows the face, and the return still uses the back.
    const forOpponent = cardFlightSpecFor(cancelled, context(
      onStack(faceDownOnStack, hidden),
      inHand(faceUpInHand, hidden),
    ));
    expect(forOpponent).toMatchObject({
      route: { from: "Stack", to: "Hand", ownerId: 0 },
      startFace: null,
      endFace: null,
      endColors: null,
    });
    expect(forOpponent?.startBack).toEqual(coral);
    expect(forOpponent?.endBack).toEqual(coral);
    expect(JSON.stringify(forOpponent)).not.toContain("Glacial Stalker");
  });

  it.each([
    { from: "Library", faceDown: false },
    { from: "Exile", faceDown: true },
  ] as const)("shows a back at departure from hidden $from and uses the committed front", ({ from, faceDown }) => {
    const source = card.params({ zone: from, face_down: faceDown }).build();
    const pre = stateWith(from === "Library" ? hidden(source) : visible(source));
    const post = stateWith(visible(card.onBattlefield().params({ incarnation: 2 }).build()));
    const entry = { type: "ZoneChanged", data: {
      object_id: X, from, to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    expect(cardFlightSpecFor(entry, context(pre, post))).toMatchObject({
      startFace: null, endFace: { cardName: "Llanowar Elves", faceIndex: 0 },
    });
    expect(cardFlightSpecFor({ ...entry, data: { ...entry.data, record: { entered_incarnation: 1 } } }, context(pre, post)))
      .toBeNull();
  });

  it.each([["Library", true], ["Library", false], ["Graveyard", true]] as const)(
    "a card put onto the battlefield face down from the %s keeps its back on the way (seen before: %s)",
    (from, seen) => {
      // CR 708.5: its controller may look at it, so their own state carries its name.
      const trickster = gameObjectFactory.withId(X).named("Coral Trickster").creature(2, 1);
      const before = trickster.params({ zone: from }).build();
      const pre = stateWith(seen ? visible(before) : hidden(before));
      const landed = trickster.onBattlefield().params({ incarnation: 2 });
      const entry = { type: "ZoneChanged", data: {
        object_id: X, from, to: "Battlefield", record: { entered_incarnation: 2 },
      } } as const;
      const manifested = cardFlightSpecFor(entry, context(pre, stateWith(visible(landed.params({ face_down: true }).build()))));
      expect(manifested).toMatchObject({
        route: { from, to: "Battlefield", ownerId: 0 }, startFace: null, endFace: null, endColors: null,
      });
      expect(JSON.stringify(manifested)).not.toContain("Coral Trickster");
      expect(cardFlightSpecFor(entry, context(pre, stateWith(visible(landed.build()))))?.endFace)
        .toMatchObject({ cardName: "Coral Trickster" });
    },
  );

  it("a cancelled cast with no owner in the post state has no flight", () => {
    // CR 733.1: the return is routed by the card's owner; the event's player is
    // the caster and is not a substitute when the post state has no owner.
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
    const pre = buildGameState({
      objects: buildObjectMap(visible(bolt.params({ zone: "Stack" }).build())),
      stack: [buildStackEntry({ id: X, source_id: X })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: X }),
    });
    const cancelled: AnimationEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Hand" },
    };

    expect(cardFlightSpecFor(cancelled, context(pre, stateWith()))).toBeNull();
  });

  it("a cancelled cast of another player's card returns to the owner's hand", () => {
    // A routing check on a hand-built state. Silent-Blade Oni (“Whenever this
    // creature deals combat damage to a player, look at that player's hand. You
    // may cast a spell from among those cards without paying its mana cost.”)
    // lets seat 0 cast seat 1's Lightning Bolt; backing out of the cast returns
    // it to its owner's hand (CR 733.1), not the caster's.
    const coral = { seat: 0, sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" } } as const;
    const slate = { seat: 1, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } as const;
    const players = buildPlayers([{ id: 0, sleeve: coral.sleeve }, { id: 1, sleeve: slate.sleeve }]);
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant().ownedBy(1).controlledBy(0);
    const back = { players, card_back_seats: { [X]: 1 } };
    const pre = buildGameState({
      objects: buildObjectMap(visible(bolt.params({ zone: "Stack" }).build())),
      stack: [buildStackEntry({ id: X, source_id: X, controller: 0 })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: X }),
      ...back,
    });
    const post = buildGameState({
      objects: buildObjectMap(visible(bolt.inHand().params({ controller: 1 }).build())),
      ...back,
    });
    const cancelled: AnimationEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Hand" },
    };

    const spec = cardFlightSpecFor(cancelled, context(pre, post));
    expect(spec).toMatchObject({
      objectId: X,
      route: { from: "Stack", to: "Hand", ownerId: 1 },
      startFace: { cardName: "Lightning Bolt" },
      endFace: { cardName: "Lightning Bolt" },
    });
    expect(spec?.startBack).toEqual(slate);
    expect(spec?.endBack).toEqual(slate);
  });

  it("a cancelled Garth One-Eye copy cast from outside the game has no flight", () => {
    // Garth One-Eye — {W}{U}{B}{R}{G} Legendary Creature — Human Wizard 5/5;
    // “{T}: Choose a card name that hasn't been chosen from among Disenchant,
    // Braingeyser, Terror, Shivan Dragon, Regrowth, and Black Lotus. Create a copy
    // of the card with the chosen name. You may cast the copy. (You still pay its
    // costs.)”
    // Disenchant — {1}{W} Instant; “Destroy target artifact or enchantment.”
    // CR 707.13 + CR 400.11 + CR 733.1: Garth creates the Disenchant copy outside
    // the game and stages it in exile; the cast is from no zone, so cancelling it
    // mid-payment reports no zone to return to
    // (crates/engine/tests/integration/cost_mod_cast_origin_not_hand.rs,
    // cancelling_garths_copy_cast_reports_no_zone_to_return_to).
    const garth = visible(gameObjectFactory.withId(1).named("Garth One-Eye").legendary().creature(5, 5).onBattlefield().build());
    const disenchantCopy = visible(gameObjectFactory.withId(X).named("Disenchant").instant().withCost(["White"], 1).params({
      is_copy: true,
      zone: "Exile",
    }).build());
    const pre = buildGameState({
      objects: buildObjectMap(garth, disenchantCopy),
      stack: [buildStackEntry({ id: X, source_id: X })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: X, card_id: X }),
    });
    // CR 704.5e: a copy in a zone other than the stack or battlefield ceases to exist.
    const post = stateWith(garth);
    const cancelled: AnimationEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: null },
    };

    expect(cardFlightSpecFor(cancelled, context(pre, post))).toBeNull();
  });

  it("V3-4d: a hidden face yields no snapshot, and nothing is derived from its name", () => {
    const pre = stateWith(hidden(card.inHand().named("Secret Hand Card").build()));
    const post = stateWith(visible(card.params({ zone: "Stack" }).build()));

    const spec = cardFlightSpecFor(spellCast, context(pre, post));
    expect(spec?.startFace).toBeNull();
    expect(spec?.endFace).toMatchObject({ cardName: "Llanowar Elves" });
    expect(JSON.stringify(spec)).not.toContain("Secret Hand Card");

    const bothHidden = cardFlightSpecFor(
      spellCast,
      context(pre, stateWith(hidden(card.params({ zone: "Stack" }).build()))),
    );
    expect(bothHidden).toMatchObject({ route: { from: "Hand", to: "Stack", ownerId: 0 }, startFace: null, endFace: null });
  });

  it("V4-3: the landing tint takes the engine's colours, and a hidden face gets none", () => {
    const pre = stateWith(visible(card.params({ zone: "Stack" }).build()));
    const green = stateWith(visible(card.params({ color: ["Green", "White"] }).onBattlefield().build()));
    expect(cardFlightSpecFor(zoneChanged("Stack", "Battlefield"), context(pre, green))?.endColors)
      .toEqual(["Green", "White"]);

    const facedown = stateWith(hidden(card.params({ color: ["Green"] }).onBattlefield().build()));
    expect(cardFlightSpecFor(zoneChanged("Stack", "Battlefield"), context(pre, facedown))?.endColors).toBeNull();
  });

  it("V5-1: a library-to-hand move flies from the library to the hand, face up only when the engine shows it", () => {
    const pre = stateWith(hidden(card.params({ zone: "Library" }).build()));
    const own = cardFlightSpecFor(zoneChanged("Library", "Hand"), context(pre, stateWith(visible(card.inHand().build()))));
    expect(own).toMatchObject({ route: { from: "Library", to: "Hand", ownerId: 0 }, startFace: null, delayMs: 0 });
    expect(own?.endFace).toMatchObject({ cardName: "Llanowar Elves" });

    const opponentCard = gameObjectFactory.withId(X).named("Lightning Bolt").ownedBy(1);
    const opponent = cardFlightSpecFor(
      zoneChanged("Library", "Hand"),
      context(pre, stateWith(hidden(opponentCard.inHand().build()))),
    );
    expect(opponent).toMatchObject({ route: { from: "Library", to: "Hand", ownerId: 1 }, startFace: null, endFace: null });
    expect(JSON.stringify(opponent)).not.toContain("Lightning Bolt");

    // A revealed library top starts face up, so the card does not turn over.
    const revealed = stateWith(visible(card.params({ zone: "Library" }).build()));
    const fromTop = cardFlightSpecFor(zoneChanged("Library", "Hand"), context(revealed, stateWith(visible(card.inHand().build()))));
    expect(fromTop?.startFace).toMatchObject({ cardName: "Llanowar Elves" });

    // No post object, no owner to route to.
    expect(cardFlightSpecFor(zoneChanged("Library", "Hand"), context(pre, stateWith()))).toBeNull();
  });

  it("V5-2: each owner's draws use their own full stagger at the Director's pace", () => {
    const owners = [0, 1, 0, 3, 1, 3, 3];
    const events: GameEvent[] = owners.flatMap((owner, i) => [
      { type: "ZoneChanged", data: { object_id: 100 + i, from: "Library", to: "Hand" } },
      { type: "CardDrawn", data: { object_id: 100 + i, player_id: owner, nth_in_turn: 1, nth_in_step: 1 } },
    ]);
    const [step] = normalizeEvents(events);
    const stepEvents = step.effects.map(({ event }) => event);
    const post = stateWith(...owners.map((owner, i) => hidden(
      gameObjectFactory.withId(100 + i).named("Llanowar Elves").ownedBy(owner).inHand().build(),
    )));
    for (const pace of [1, 2]) {
      const delays = step.effects.map((effect) => {
        const spec = cardFlightSpecFor(effect.event, {
          ...context(null, post, pace, stepEvents),
          draw: {
            anchors: { from: null, to: { x: 0, y: 0, w: 0, h: 0, angleDeg: 0 }, layer: "board" },
            timing: effect.drawFlight!,
            snapshot: null,
            projectionEpoch: 0,
            startsFaceUp: false,
            cancelEpoch: presentationCancelEpoch(),
          },
        });
        return spec?.delayMs;
      });
      expect(delays).toEqual([0, 0, 120, 0, 120, 120, 240].map((delay) => delay * pace));
    }
  });

  it("V3-4e: zone moves without a flight and other events have no flight", () => {
    const pre = stateWith(visible(card.inHand().build()));
    const post = stateWith(visible(card.onBattlefield().build()));
    const ctx = context(pre, post);

    expect(cardFlightSpecFor(zoneChanged("Battlefield", "Exile"), ctx)).toBeNull();
    expect(cardFlightSpecFor(zoneChanged("Battlefield", "Graveyard"), ctx)).toBeNull();
    expect(cardFlightSpecFor(zoneChanged("Hand", "Command"), ctx)).toBeNull();
    expect(cardFlightSpecFor({ type: "TokenCreated", data: { object_id: X, name: "Elf", source_id: 3 } }, ctx)).toBeNull();
    expect(
      cardFlightSpecFor(
        { type: "DamageDealt", data: { source_id: X, target: { Player: 1 }, amount: 2, is_combat: false } },
        ctx,
      ),
    ).toBeNull();
    // Reach guard: the same context does route a Stack→Battlefield move.
    expect(cardFlightSpecFor(zoneChanged("Stack", "Battlefield"), ctx)).not.toBeNull();
  });

  it("flies only uncovered battlefield-to-graveyard moves, using the actual owner and viewer visibility", () => {
    // Llanowar Elves — “{T}: Add {G}.”
    const move = zoneChanged("Battlefield", "Graveyard");
    const elves = card.onBattlefield().ownedBy(4).controlledBy(2);
    const pre = stateWith(hidden(elves.build()));
    const post = stateWith(hidden(elves.inGraveyard().build()));
    const ctx = { ...context(pre, post, 2, [move]), quietRemovalPacing: 1.5 };
    expect(cardFlightSpecFor(move, ctx)).toMatchObject({
      route: { from: "Battlefield", to: "Graveyard", ownerId: 4 },
      startFace: null, endFace: null, endColors: null, delayMs: 420,
      drain: { delayMs: 0, durationMs: 510 },
    });
    expect(cardFlightSpecFor(move, { ...ctx, quietRemovalPacing: 0 })).toBeNull();
    for (const report of [
      { type: "CreatureDestroyed", data: { object_id: X, source_id: null } },
      { type: "PermanentSacrificed", data: { object_id: X, player_id: 2 } },
    ] satisfies AnimationEvent[]) {
      expect(cardFlightSpecFor(move, { ...ctx, stepEvents: [move, report] })).toBeNull();
    }
  });

  it("V7-1: a creature put onto the battlefield from hand lands face up", () => {
    const pre = stateWith(visible(card.inHand().build()));
    const post = stateWith(visible(card.onBattlefield().build()));

    expect(cardFlightSpecFor(zoneChanged("Hand", "Battlefield"), context(pre, post))).toMatchObject({
      route: { from: "Hand", to: "Battlefield", ownerId: 0 },
      startFace: { cardName: "Llanowar Elves" },
      endFace: { cardName: "Llanowar Elves" },
    });
  });

  it("V7-2: a cast flies from the zone it is cast from, announced or cast", () => {
    const post = stateWith(visible(card.params({ zone: "Stack" }).build()));
    const announced: AnimationEvent = { type: "StackPushed", data: { object_id: X } };

    expect(cardFlightSpecFor(announced, context(stateWith(visible(card.inHand().build())), post))?.route)
      .toEqual({ from: "Hand", to: "Stack", ownerId: 0 });
    expect(cardFlightSpecFor(spellCast, context(stateWith(visible(card.params({ zone: "Graveyard" }).build())), post))?.route)
      .toEqual({ from: "Graveyard", to: "Stack", ownerId: 0 });
    // No pre object means no zone to fly from.
    expect(cardFlightSpecFor(announced, context(null, post))).toBeNull();
  });

  it("V7-4: a cast completing after a paused announcement has no second flight", () => {
    const announced = {
      ...stateWith(visible(card.inHand().build())),
      stack: [buildStackEntry({ id: X, source_id: X })],
      waiting_for: buildManaPaymentWaitingFor(),
      pending_cast: buildPendingCast({ object_id: X }),
      has_pending_cast: true,
      derived: {
        stack_entry_details: {
          [X]: { source_name: "Llanowar Elves", kind_label: "Spell", is_pending: true },
        },
      },
    };
    const post = stateWith(visible(card.params({ zone: "Stack" }).build()));

    expect(cardFlightSpecFor(spellCast, context(announced, post))).toBeNull();
  });

  it("V3-4f: pace 0 has no flight; any other pace is carried on the spec", () => {
    const pre = stateWith(visible(card.inHand().build()));
    const post = stateWith(visible(card.params({ zone: "Stack" }).build()));

    expect(cardFlightSpecFor(spellCast, context(pre, post, 0))).toBeNull();
    expect(cardFlightSpecFor(zoneChanged("Stack", "Battlefield"), context(pre, post, 0))).toBeNull();
    expect(cardFlightSpecFor(spellCast, context(pre, post, 1.5))?.pace).toBe(1.5);
  });
});

describe("cardFlightSpecFor zone moves", () => {
  const SOURCE = 3;
  const TOKEN = 50;

  it.each<[Zone, Zone]>([
    ["Stack", "Hand"],
    ["Stack", "Library"],
    ["Stack", "Exile"],
    ["Stack", "Command"],
    ["Library", "Graveyard"],
    ["Library", "Exile"],
    ["Library", "Battlefield"],
    ["Hand", "Graveyard"],
    ["Hand", "Library"],
    ["Hand", "Exile"],
    ["Graveyard", "Hand"],
    ["Graveyard", "Battlefield"],
    ["Graveyard", "Library"],
    ["Graveyard", "Exile"],
    ["Exile", "Hand"],
    ["Exile", "Battlefield"],
    ["Exile", "Graveyard"],
    ["Exile", "Library"],
    ["Battlefield", "Hand"],
    ["Battlefield", "Library"],
  ])("V11-1: a %s→%s move flies to its owner's zone", (from, to) => {
    const post = stateWith(visible(card.params({ zone: to, owner: 1, incarnation: 2 }).build()));
    const event = { type: "ZoneChanged", data: {
      object_id: X, from, to, ...(to === "Battlefield" && { record: { entered_incarnation: 2 } }),
    } } as const;
    const spec = cardFlightSpecFor(event, context(null, post));
    expect(spec).toMatchObject({
      objectId: X,
      sourceId: X,
      route: { from, to, ownerId: 1, ...(from === "Library" && to === "Battlefield" && { libraryPileSeat: 1 }) },
    });
    expect(spec?.returnsCancelledCast).toBeUndefined();
  });

  it("V11-2: sacrifice collapses in place, while its graveyard entry remains engine-owned", () => {
    const sacrificed: AnimationEvent = { type: "PermanentSacrificed", data: { object_id: X, player_id: 0 } };
    const pre = stateWith(visible(card.onBattlefield().build()));
    const inGraveyard = stateWith(visible(card.params({ zone: "Graveyard", owner: 1 }).build()));

    expect(cardVfxSpecFor(sacrificed, context(pre, inGraveyard))).toMatchObject({
      kind: "dissolve", look: "sacrifice",
      face: { cardName: "Llanowar Elves" },
    });
    expect(cardFlightSpecFor(sacrificed, context(pre, stateWith(visible(card.params({ zone: "Exile" }).build()))))).toBeNull();
    expect(cardFlightSpecFor(sacrificed, context(pre, stateWith()))).toBeNull();
  });

  it("V11-3: a token comes out of the spell or permanent that created it, showing its face from the start", () => {
    const created: AnimationEvent = { type: "TokenCreated", data: { object_id: TOKEN, name: "Elf Warrior", source_id: SOURCE } };
    const token = visible(gameObjectFactory.withId(TOKEN).named("Elf Warrior").creature(1, 1).onBattlefield().build());
    const source = gameObjectFactory.withId(SOURCE).named("Elvish Promenade");
    const post = stateWith(token);

    for (const zone of ["Stack", "Battlefield"] as const) {
      const pre = stateWith(visible(source.params({ zone }).build()));
      expect(cardFlightSpecFor(created, context(pre, post))).toMatchObject({
        objectId: TOKEN,
        sourceId: SOURCE,
        route: { from: zone, to: "Battlefield", ownerId: 0 },
        startFace: { cardName: "Elf Warrior" },
        endFace: { cardName: "Elf Warrior" },
      });
    }
    // A source in another zone, or none, has no surface the token leaves from.
    expect(cardFlightSpecFor(created, context(stateWith(visible(source.params({ zone: "Graveyard" }).build())), post))).toBeNull();
    expect(cardFlightSpecFor(created, context(stateWith(), post))).toBeNull();
  });

  it("V11-4: a batch past the cap presents Classic; the rest leave inside the step's first half", () => {
    const count = FLIGHT_BATCH_MAX + 2;
    const mills = Array.from({ length: count }, (_, i): AnimationEvent => ({
      type: "ZoneChanged",
      data: { object_id: 100 + i, from: "Library", to: "Graveyard" },
    }));
    const post = stateWith(...mills.map((_, i) => visible(gameObjectFactory.withId(100 + i).inGraveyard().build())));
    const specs = mills.map((mill) => cardFlightSpecFor(mill, context(null, post, 1, mills)));

    expect(specs.slice(0, FLIGHT_BATCH_MAX).every((spec) => spec !== null)).toBe(true);
    expect(specs.slice(FLIGHT_BATCH_MAX)).toEqual([null, null]);
    expect(specs[FLIGHT_BATCH_MAX - 1]?.delayMs).toBeLessThanOrEqual(500 / 2);
    // The gap counts the whole batch, including the cards that present
    // Classic, so a mixed batch keeps one order from first card to last.
    expect(specs[FLIGHT_BATCH_MAX - 1]?.delayMs).toBeCloseTo(
      ((FLIGHT_BATCH_MAX - 1) * (500 / 2)) / (count - 1),
      8,
    );
  });
});

describe("cardVfxSpecFor", () => {
  const destroyed: AnimationEvent = { type: "CreatureDestroyed", data: { object_id: X, source_id: null } };

  it("V8-9: a destroyed permanent shatters with the face it showed; flights are unchanged", () => {
    const pre = stateWith(visible(card.onBattlefield().build()));
    const post = stateWith(visible(card.params({ zone: "Graveyard" }).build()));

    expect(cardVfxSpecFor(destroyed, context(pre, post))).toEqual({
      kind: "shatter",
      destroyerId: null,
      objectId: X,
      face: expect.objectContaining({ cardName: "Llanowar Elves" }),
      pace: 1,
      owningStepMs: 500,
      snapshotSeq: 1,
      sweep: null,
    });
    expect(cardVfxSpecFor(zoneChanged("Stack", "Battlefield"), context(pre, post))?.kind).toBe("flight");
  });

  it("V11-5: a destruction or sacrifice a replacement sent to exile, a hand or a library is its zone change's to present", () => {
    const pre = stateWith(visible(card.onBattlefield().build()));
    const sacrificed: AnimationEvent = { type: "PermanentSacrificed", data: { object_id: X, player_id: 0 } };
    const moved = (to: Zone): AnimationEvent => ({ type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to } });
    for (const zone of ["Exile", "Hand", "Library"] as const) {
      const post = stateWith(visible(card.params({ zone }).build()));
      for (const event of [destroyed, sacrificed]) {
        expect(cardVfxSpecFor(event, context(pre, post, 1, [moved(zone), event]))).toEqual({ kind: "covered", objectId: X });
      }
    }
    // Its own move to the graveyard leaves the destruction to shatter.
    const graveyard = stateWith(visible(card.inGraveyard().build()));
    expect(cardVfxSpecFor(destroyed, context(pre, graveyard, 1, [moved("Graveyard"), destroyed]))?.kind).toBe("shatter");
    expect(cardVfxSpecFor(destroyed, context(pre, pre, 0))).toBeNull();
  });

  it.each(["CreatureDestroyed", "PermanentSacrificed"] as const)("V17-4: a %s library redirect keeps its shuffle and shows only its flight", (type) => {
    const pre = stateWith(visible(card.onBattlefield().build()));
    const post = stateWith(hidden(card.params({ zone: "Library" }).build()));
    const terminal: GameEvent = type === "CreatureDestroyed"
      ? { type, data: { object_id: X, source_id: 9 } }
      : { type, data: { object_id: X, player_id: 0 } };
    // zone_pipeline's library delivery tail reports the shuffle before the
    // destruction/sacrifice reports completion.
    const events: GameEvent[] = [
      { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Library" } },
      { type: "PlayerPerformedAction", data: { player_id: 0, action: "ShuffledLibrary" } },
      terminal,
    ];
    const steps = normalizeEvents(events);
    expect(steps).toHaveLength(1);
    const stepEvents = steps[0].effects.map(({ event }) => event);
    expect(stepEvents).toEqual(events);
    const ctx = context(pre, post, 1, stepEvents);
    expect(cardVfxSpecFor(stepEvents[0], ctx)).toMatchObject({ kind: "flight", route: { from: "Battlefield", to: "Library" } });
    expect(cardVfxSpecFor(stepEvents[1], ctx)).toBeNull();
    expect(cardVfxSpecFor(stepEvents[2], ctx)).toEqual({ kind: "covered", objectId: X });
  });

  it("V16-8: a token reads its move from the step, having ceased to exist wherever it went", () => {
    const token = stateWith(visible(card.onBattlefield().params({ is_token: true }).build()));
    const gone = stateWith();
    const sacrificed: AnimationEvent = { type: "PermanentSacrificed", data: { object_id: X, player_id: 0 } };
    const moved = (to: Zone): AnimationEvent => ({ type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to } });
    // Exiled by a replacement: its exile dissolves, and its destruction or sacrifice shows nothing more.
    for (const event of [destroyed, sacrificed]) {
      expect(cardVfxSpecFor(event, context(token, gone, 1, [moved("Exile"), event]))).toEqual({ kind: "covered", objectId: X });
    }
    // To the graveyard: a destroyed token shatters, and a sacrificed one dissolves where it lay.
    expect(cardVfxSpecFor(destroyed, context(token, gone, 1, [moved("Graveyard"), destroyed]))?.kind).toBe("shatter");
    expect(cardVfxSpecFor(sacrificed, context(token, gone, 1, [moved("Graveyard"), sacrificed]))).toEqual({
      kind: "dissolve",
      look: "sacrifice",
      objectId: X,
      face: expect.objectContaining({ objectId: X }),
      holderId: null,
      pace: 1,
      owningStepMs: 500,
      snapshotSeq: 1,
    });
    // A sacrificed card shares the collapse, while its graveyard entry remains.
    const inGraveyard = stateWith(visible(card.inGraveyard().build()));
    expect(cardVfxSpecFor(sacrificed, context(token, inGraveyard, 1, [moved("Graveyard"), sacrificed]))).toMatchObject({ kind: "dissolve", look: "sacrifice" });
  });

  it("V11-5: a token's entry from no zone has no card VFX; its creation flies it", () => {
    const entered: AnimationEvent = { type: "ZoneChanged", data: { object_id: X, from: null, to: "Battlefield" } };
    const token = stateWith(visible(card.onBattlefield().params({ is_token: true }).build()));
    expect(cardVfxSpecFor(entered, context(null, token))).toBeNull();
  });

  it("V8-9: no pre object or pace 0 has no shatter", () => {
    const pre = stateWith(visible(card.onBattlefield().build()));
    expect(cardVfxSpecFor(destroyed, context(null, pre))).toBeNull();
    expect(cardVfxSpecFor(destroyed, context(pre, pre, 0))).toBeNull();
  });
});

describe("cardVfxSpecFor counters", () => {
  it("V13-3: counters put on or removed from a permanent play as a counter change; pace 0 has none", () => {
    const added: AnimationEvent = { type: "CounterAdded", data: { object_id: X, counter_type: "P1P1", count: 2 } };
    const removed: AnimationEvent = { type: "CounterRemoved", data: { object_id: X, counter_type: "loyalty", count: 1 } };

    expect(cardVfxSpecFor(added, context(null, null))).toEqual({
      kind: "counter",
      objectId: X,
      counterType: "P1P1",
      change: "added",
      count: 2,
      pace: 1,
    });
    expect(cardVfxSpecFor(removed, context(null, null))).toMatchObject({ change: "removed", counterType: "loyalty" });
    expect(cardVfxSpecFor(added, context(null, null, 0))).toBeNull();
  });
});

describe("cardVfxSpecFor exile", () => {
  it("V9-5: a permanent exiled from the battlefield dissolves, toward the permanent holding it if any", () => {
    const pre = stateWith(visible(card.onBattlefield().build()));
    const post = stateWith(visible(card.params({ zone: "Exile" }).build()));

    expect(cardVfxSpecFor(zoneChanged("Battlefield", "Exile"), context(pre, post))).toEqual({
      kind: "dissolve",
      look: "exile",
      objectId: X,
      face: expect.objectContaining({ cardName: "Llanowar Elves" }),
      holderId: null,
      pace: 1,
      owningStepMs: 500,
      snapshotSeq: 1,
    });

    const held = { ...post, derived: { ...post.derived, linked_exile_ids: { "3": [9, X] } } } as GameState;
    expect(cardVfxSpecFor(zoneChanged("Battlefield", "Exile"), context(pre, held))).toMatchObject({ holderId: 3 });
  });

  it("V9-5: exile from another zone, a missing pre object or pace 0 has no dissolve", () => {
    const pre = stateWith(visible(card.inHand().build()));
    expect(cardVfxSpecFor(zoneChanged("Hand", "Exile"), context(pre, pre))?.kind).toBe("flight");
    expect(cardVfxSpecFor(zoneChanged("Battlefield", "Exile"), context(null, pre))).toBeNull();
    expect(cardVfxSpecFor(zoneChanged("Battlefield", "Exile"), context(pre, pre, 0))).toBeNull();
  });
});

describe("cardVfxSpecFor damage", () => {
  const SPELL = 20;
  const shock = gameObjectFactory.withId(SPELL).named("Shock").instant().params({ zone: "Stack", color: ["Red"] });
  const damage = (target: TargetRef, isCombat = false): AnimationEvent => ({
    type: "DamageDealt",
    data: { source_id: SPELL, target, amount: 2, is_combat: isCombat },
  });
  const pre = buildGameState({
    objects: buildObjectMap(shock.build(), visible(card.onBattlefield().ownedBy(1).build())),
    stack: [buildStackEntry({ id: SPELL, source_id: SPELL })],
  });

  it("V10-11: a resolving spell's damage strikes a player, or a permanent with the face it shows", () => {
    expect(cardVfxSpecFor(damage({ Player: 1 }), context(pre, pre))).toEqual({
      kind: "damage",
      snapshotSeq: 1,
      cause: "fire",
      origin: { zone: "Stack", objectId: SPELL, ownerId: 0 },
      target: { kind: "player", playerId: 1 },
      amount: 2,
      pace: 1,
      owningStepMs: 500,
    });
    expect(cardVfxSpecFor(damage({ Object: X }), context(pre, pre))).toMatchObject({
      target: { kind: "permanent", objectId: X, face: expect.objectContaining({ cardName: "Llanowar Elves" }) },
    });
  });

  // CR 708.5: a player may look at a face-down permanent they control, so their
  // own state carries its real name. The board still shows its back.
  describe("on a face-down permanent", () => {
    const Z = 8;
    const trickster = gameObjectFactory.named("Coral Trickster").creature(2, 1);
    const stateOf = (...objects: GameObject[]) => ({
      ...pre, objects: buildObjectMap(shock.build(), ...objects.map(visible)),
    });
    const faceOf = (objectId: number, state: GameState, post = state) => {
      const spec = cardVfxSpecFor(damage({ Object: objectId }), context(state, post));
      if (spec?.kind !== "damage" || spec.target.kind !== "permanent") throw new Error("no strike on a permanent");
      return spec.target.face;
    };
    const up = trickster.withId(X).onBattlefield().build();
    // CR 708.2a: by default a face-down permanent is a 2/2.
    const down = { ...up, face_down: true, power: 2, toughness: 2 };

    it("strikes with no face, while a face-up card beside it keeps its art", () => {
      const state = stateOf(down, trickster.withId(Z).onBattlefield().build());
      expect(faceOf(X, state)).toBeNull();
      expect(faceOf(Z, state)).toMatchObject({ cardName: "Coral Trickster" });
    });

    it("strikes with no face for a viewer who has stolen it", () => {
      expect(faceOf(X, stateOf({ ...down, owner: 1, controller: 0 }))).toBeNull();
    });

    it("follows the board when the same update turns it over", () => {
      expect(faceOf(X, stateOf(down), stateOf(up))).toBeNull();
      expect(faceOf(X, stateOf(up), stateOf(down))).toMatchObject({ cardName: "Coral Trickster" });
    });
  });

  it("V10-11: combat damage, a missing target or pace 0 has no strike", () => {
    expect(cardVfxSpecFor(damage({ Player: 1 }, true), context(pre, pre))).toBeNull();
    expect(cardVfxSpecFor(damage({ Object: 99 }), context(pre, pre))).toBeNull();
    expect(cardVfxSpecFor(damage({ Player: 1 }), context(pre, pre, 0))).toBeNull();
  });

  it("a hit of 0 with prevented damage offers a caught strike of the prevented amount", () => {
    const hit: AnimationEvent = {
      type: "DamageDealt",
      data: { source_id: SPELL, target: { Player: 1 }, amount: 0, is_combat: false },
    };

    expect(cardVfxSpecFor(hit, { ...context(pre, pre), prevented: [2] })).toEqual({
      kind: "damage",
      snapshotSeq: 1,
      cause: "fire",
      origin: { zone: "Stack", objectId: SPELL, ownerId: 0 },
      target: { kind: "player", playerId: 1 },
      amount: 2,
      caught: true,
      pace: 1,
      owningStepMs: 500,
    });
    expect(cardVfxSpecFor(hit, { ...context(pre, pre), prevented: [1, 2] })).toMatchObject({ amount: 2, caught: true });
    expect(cardVfxSpecFor(hit, { ...context(pre, pre), prevented: [] })).toMatchObject({ amount: 0 });
    expect(cardVfxSpecFor(hit, { ...context(pre, pre), prevented: [] })).not.toHaveProperty("caught");
  });
});

describe("a counter", () => {
  const COUNTER = 20;
  const OTHER = 30;
  const counterspell = (color: ManaColor[]) =>
    gameObjectFactory.withId(COUNTER).named("Counterspell").instant().params({ zone: "Stack", color });
  const giant = gameObjectFactory.withId(X).named("Hill Giant").creature(3, 3).ownedBy(1);
  const other = gameObjectFactory.withId(OTHER).named("Opt").instant();
  const countered: AnimationEvent = { type: "SpellCountered", data: { object_id: X, countered_by: COUNTER } };
  const toGraveyard = (objectId: number): AnimationEvent => ({
    type: "ZoneChanged",
    data: { object_id: objectId, from: "Stack", to: "Graveyard" },
  });
  const step = [countered, toGraveyard(X), toGraveyard(OTHER), toGraveyard(COUNTER)];

  function counterContext(color: ManaColor[], pace = 1) {
    const pre = buildGameState({
      objects: buildObjectMap(
        counterspell(color).build(),
        visible(giant.params({ zone: "Stack" }).build()),
        visible(other.params({ zone: "Stack" }).build()),
      ),
      stack: [buildStackEntry({ id: X, source_id: X }), buildStackEntry({ id: COUNTER, source_id: COUNTER })],
    });
    const post = stateWith(
      counterspell(color).inGraveyard().build(),
      visible(giant.inGraveyard().build()),
      visible(other.inGraveyard().build()),
    );
    return context(pre, post, pace, step);
  }

  it("V14-3: non-counter travel keeps its batch stagger", () => {
    const ctx = counterContext(["Blue"]);
    expect(cardFlightSpecFor(step[2], ctx)).toMatchObject({ objectId: OTHER, delayMs: 90 });
    expect(cardFlightSpecFor(step[3], ctx)).toMatchObject({ objectId: COUNTER, delayMs: 180 });
  });

  it("V14-4: a counter's ripple leaves from the resolving counter to the countered entry", () => {
    expect(cardVfxSpecFor(countered, counterContext(["Blue"]))).toEqual({
      kind: "ripple",
      origin: { zone: "Stack", objectId: COUNTER, ownerId: 0 },
      targetId: X,
      look: "water",
      pace: 1,
    });
    expect(cardVfxSpecFor(countered, counterContext(["Black"], 2))).toMatchObject({
      look: "pale",
    });
    expect(cardVfxSpecFor(countered, counterContext(["Blue"], 0))).toBeNull();
    // A counter that is not what resolves (none on the stack) has no ripple.
    expect(cardVfxSpecFor(countered, context(stateWith(), null))).toBeNull();
  });
});

describe("a sweep", () => {
  const SPELL = 40;
  const OTHER = 41;
  const other = gameObjectFactory.withId(OTHER).named("Hill Giant").creature(3, 3).ownedBy(1);
  const bounced = (objectId: number): AnimationEvent => ({
    type: "ZoneChanged",
    data: { object_id: objectId, from: "Battlefield", to: "Hand" },
  });
  const destroyedEvent = (objectId: number, sourceId: number | null = SPELL): AnimationEvent => ({ type: "CreatureDestroyed", data: { object_id: objectId, source_id: sourceId } });

  /** A spell of `color` its controller, player 1, is resolving, over two creatures. */
  function sweepContext(color: ManaColor[], step: readonly AnimationEvent[], to: Zone) {
    const pre = buildGameState({
      objects: buildObjectMap(
        gameObjectFactory.withId(SPELL).named("Evacuation").instant().controlledBy(1).params({ zone: "Stack", color }).build(),
        visible(card.onBattlefield().build()),
        visible(other.onBattlefield().build()),
      ),
      stack: [buildStackEntry({ id: SPELL, source_id: SPELL, controller: 1 })],
    });
    const post = stateWith(visible(card.params({ zone: to }).build()), visible(other.params({ zone: to }).build()));
    return context(pre, post, 1, step);
  }

  it("V15-1: a blue spell returning several permanents to hand sends a wave from its controller's side; each leaves as it arrives", () => {
    const step = [bounced(X), bounced(OTHER)];
    expect(cardFlightSpecFor(step[1], sweepContext(["Blue"], step, "Hand"))).toMatchObject({
      objectId: OTHER,
      delayMs: 0,
      sweep: { look: "tsunami", casterId: 1, memberIds: [X, OTHER] },
    });
    // A spell of another colour, or a lone bounce, sends no wave; the batch keeps its stagger.
    expect(cardFlightSpecFor(step[1], sweepContext(["Red"], step, "Hand"))).toMatchObject({ delayMs: 90, sweep: null });
    expect(cardFlightSpecFor(step[0], sweepContext(["Blue"], [step[0]], "Hand"))?.sweep).toBeNull();
  });

  it("V17-3: destruction follows its source's colours and controller, apart from the top stack spell and other deaths", () => {
    const DIFFERENT = 70;
    const step = [destroyedEvent(X), destroyedEvent(OTHER), destroyedEvent(71, DIFFERENT), destroyedEvent(72, null)];
    const ctx = sweepContext(["Black"], step, "Graveyard");
    ctx.pre!.objects[DIFFERENT] = gameObjectFactory.withId(DIFFERENT).instant().controlledBy(0).params({ zone: "Stack" }).build({ color: ["White"] });
    ctx.pre!.stack.push(buildStackEntry({ id: DIFFERENT, source_id: DIFFERENT, controller: 0 }));
    expect(cardVfxSpecFor(step[0], ctx)).toMatchObject({
      destroyerId: SPELL, sweep: { look: "smoke", casterId: 1, memberIds: [X, OTHER] },
    });
    expect(cardVfxSpecFor(destroyedEvent(X, null), ctx)).toMatchObject({ destroyerId: null, sweep: null });
  });

  it("V15-2: a spell destroying several permanents sweeps light when white and smoke when black; other colours break them at once", () => {
    const step = [zoneChanged("Battlefield", "Graveyard"), destroyedEvent(X), destroyedEvent(OTHER)];
    const lookFor = (color: ManaColor[], events = step) => {
      const spec = cardVfxSpecFor(destroyedEvent(X), sweepContext(color, events, "Graveyard"));
      return spec?.kind === "shatter" ? spec.sweep?.look ?? null : undefined;
    };
    expect(lookFor(["White"])).toBe("light");
    expect(lookFor(["Black"])).toBe("smoke");
    expect(lookFor(["White", "Black"])).toBe("smoke");
    expect(lookFor(["Red"])).toBeNull();
    expect(lookFor(["White"], [destroyedEvent(X)])).toBeNull();
    expect(cardVfxSpecFor(destroyedEvent(X), sweepContext(["White"], step, "Graveyard"))).toMatchObject({
      sweep: { casterId: 1, memberIds: [X, OTHER] },
    });
  });
});
