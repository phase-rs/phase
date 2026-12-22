import { afterEach, describe, expect, it, vi } from "vitest";

import type { CoreType, GameEvent, GameObject, ObjectId, Zone } from "../../adapter/types";
import { audioManager } from "../../audio/AudioManager";
import { buildObjectMap, gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { normalizeEvents } from "../eventNormalizer";

const move = (object_id: ObjectId, from: Zone | null, to: Zone, core_type: CoreType = "Creature", is_token = false): GameEvent => (
  { type: "ZoneChanged", data: { object_id, from, to, record: { core_types: [core_type], is_token } } }
);
const cast = (object_id: ObjectId): GameEvent => ({ type: "SpellCast", data: { card_id: object_id, controller: 1, object_id } });

/** The sounds one reported batch makes, on the path a live update takes. */
function sounds(events: GameEvent[], objects: GameObject[] = []): string[] {
  const playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
  const postEventState = buildGameState({ objects: buildObjectMap(...objects) });
  for (const step of normalizeEvents(events, { postEventState })) audioManager.playSfxForStep(step.effects);
  const played = playSfx.mock.calls.map(([type]) => type);
  playSfx.mockRestore();
  return played;
}

describe("a permanent an effect puts onto the battlefield", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it.each([
    // Reanimate: "Put target creature card from a graveyard onto the battlefield
    // under your control. You lose life equal to that card's mana value."
    ["Reanimate", [move(1, "Graveyard", "Battlefield")]],
    // Cloudshift: "Exile target creature you control, then return that card to
    // the battlefield under your control."
    ["Cloudshift", [move(1, "Battlefield", "Exile"), move(1, "Exile", "Battlefield")]],
    // Elvish Piper: "{G}, {T}: You may put a creature card from your hand onto
    // the battlefield."
    ["Elvish Piper", [move(1, "Hand", "Battlefield")]],
    // Living Death returns every creature card at once.
    ["Living Death", [move(1, "Graveyard", "Battlefield"), move(2, "Graveyard", "Battlefield"), move(3, "Graveyard", "Battlefield")]],
  ])("sounds once when it arrives by %s", (_, events) => {
    expect(sounds(events).filter((type) => type === "PermanentArrived")).toHaveLength(1);
  });

  // Evolving Wilds: "{T}, Sacrifice this land: Search your library for a basic
  // land card, put it onto the battlefield tapped, then shuffle."
  it("plays the land sound for a fetched land", () => {
    const played = sounds([move(1, "Library", "Battlefield", "Land")]);

    expect(played.filter((type) => type === "LandPlayed")).toHaveLength(1);
    expect(played).not.toContain("PermanentArrived");
  });

  // Outfitted Jouster conjures its Equipment straight onto the battlefield, from no zone.
  it("sounds for a card conjured there", () => {
    expect(sounds([move(1, null, "Battlefield", "Artifact")])).toEqual(["PermanentArrived"]);
  });

  // Conqueror's Galleon leaves as an artifact and returns transformed as Conqueror's Foothold, a land.
  it("goes by what arrived, not by what left", () => {
    const foothold = gameObjectFactory.land().onBattlefield().withId(1).named("Conqueror's Foothold").build();

    expect(sounds([move(1, "Exile", "Battlefield", "Artifact")], [foothold])).toEqual(["LandPlayed"]);
  });

  it.each([
    ["a resolving creature spell", [move(1, "Stack", "Battlefield")]],
    ["a created token", [move(1, null, "Battlefield", "Creature", true)]],
    ["a creature that leaves", [move(1, "Battlefield", "Graveyard")]],
  ])("adds no arrival sound for %s", (_, events) => {
    expect(sounds(events)).not.toContain("PermanentArrived");
  });

  it("plays one land sound for a played land", () => {
    const played = sounds([
      { type: "LandPlayed", data: { object_id: 1, player_id: 0, from_zone: "Hand" } },
      move(1, "Hand", "Battlefield", "Land"),
    ]);

    expect(played.filter((type) => type === "LandPlayed")).toHaveLength(1);
  });

  // A shock land's entry choice reports LandPlayed after the move.
  it("stays silent for the move of a played land whose play is reported later", () => {
    const shockLand = gameObjectFactory.land().onBattlefield().withId(1).named("Steam Vents")
      .params({ played_from_zone: "Hand" }).build();

    expect(sounds([move(1, "Hand", "Battlefield", "Land")], [shockLand])).toEqual([]);
  });

  it("leaves a meld to the meld's own cue", () => {
    const played = sounds([
      move(1, "Battlefield", "Exile"),
      move(2, "Battlefield", "Exile"),
      move(1, "Exile", "Battlefield"),
      { type: "Melded", data: { object_id: 1, partner_id: 2, controller: 0 } },
    ]);

    expect(played).not.toContain("PermanentArrived");
  });

  it("plays the shared sound once when a cast and an arrival fall together", () => {
    const played = sounds([cast(2), move(1, "Graveyard", "Battlefield")]);

    expect(played).toEqual(["SpellCast"]);
  });
});
