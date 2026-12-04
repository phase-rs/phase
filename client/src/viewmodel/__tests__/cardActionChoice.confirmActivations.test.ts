import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { GameAction, GameObject } from "../../adapter/types.ts";
import type { ActivationAffordances } from "../cardActionChoice.ts";
import {
  requiresConfirmation,
  resolveObjectActivation,
  resolveSingleActionDispatch,
} from "../cardActionChoice.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";

/**
 * `confirmActivations` preference: a lone non-mana ActivateAbility with a
 * published `object.abilities` entry must surface the existing ability chooser
 * (so a second tap commits, Esc pays nothing). The entry's existence is the
 * gate — it may carry no description. Runtime-granted abilities with no entry
 * at that index (plot from the library top) keep auto-dispatching: the client
 * has no entry, kind, or cost to present. Mana abilities (CR 605.1a) get no
 * extra step (a land that must ask which mana to make still asks). Ninjutsu
 * has its own confirmable action type.
 *
 * Fictional names only for the synthetic abilities — never attach a made-up
 * ability to a real card. The Crew, Saddle and Station cases use the printed
 * cards that have those abilities, with no body or ability of the pinger's.
 */
function makeTestPinger(overrides: Partial<GameObject> = {}): GameObject {
  return {
    id: 1,
    card_id: 100,
    owner: 0,
    controller: 0,
    zone: "Battlefield",
    tapped: false,
    face_down: false,
    flipped: false,
    transformed: false,
    damage_marked: 0,
    dealt_deathtouch_damage: false,
    attached_to: null,
    attachments: [],
    counters: {},
    name: "Test Pinger",
    power: 1,
    toughness: 1,
    loyalty: null,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    mana_cost: { type: "Cost", shards: [], generic: 1 },
    keywords: [],
    // The engine published this ability entry (index 0), so the preference
    // gate applies. A runtime-granted ability has no entry here at all (see the
    // no-entry case below); the description string is not the discriminator.
    abilities: [
      { effect: { type: "Damage" }, consumes_source: false, description: "{T}: Deal 1 damage." },
    ],
    trigger_definitions: [],
    replacement_definitions: [],
    static_definitions: [],
    color: ["Red"],
    base_power: 1,
    base_toughness: 1,
    base_keywords: [],
    base_color: ["Red"],
    timestamp: 1,
    entered_battlefield_turn: null,
    back_face: null,
    ...overrides,
  };
}

const pingAbility: GameAction = {
  type: "ActivateAbility",
  data: { source_id: 1, ability_index: 0 },
};

function tapLandAction(objectId: number): Extract<GameAction, { type: "TapLandForMana" }> {
  return {
    type: "TapLandForMana",
    data: {
      selection: {
        source: { object_id: objectId, incarnation: 1 },
        ability_index: null,
        mana_type: "Red",
        output: { type: "Concrete", data: "Red" },
        atomic_combination: null,
        restrictions: [],
        penalty: "None",
        taps_for_mana: [],
      },
    },
  };
}

const crewAction: GameAction = {
  type: "CrewVehicle",
  data: { vehicle_id: 1, creature_ids: [] },
};

const ninjutsuAction: GameAction = {
  type: "ActivateNinjutsu",
  data: { ninjutsu_object_id: 1, creature_to_return: 2 },
};

function affordancesFor(objectId: number): ActivationAffordances {
  return {
    activatableObjectIds: new Set([objectId]),
    manaTappableObjectIds: new Set(),
  };
}

describe("confirmActivations preference", () => {
  beforeEach(() => {
    usePreferencesStore.setState({ confirmActivations: false });
  });

  afterEach(() => {
    usePreferencesStore.setState({ confirmActivations: false });
  });

  it("off: auto-dispatches a lone non-mana ActivateAbility (today's behavior)", () => {
    const object = makeTestPinger();
    expect(requiresConfirmation(pingAbility, object)).toBe(false);
    expect(resolveSingleActionDispatch([pingAbility], object)).toBe(pingAbility);
  });

  it("on: a published non-mana ActivateAbility requires the chooser", () => {
    usePreferencesStore.setState({ confirmActivations: true });
    const object = makeTestPinger();
    expect(requiresConfirmation(pingAbility, object)).toBe(true);
    expect(resolveSingleActionDispatch([pingAbility], object)).toBeNull();
  });

  it("gates a lone ninjutsu action only when the preference is on", () => {
    expect(requiresConfirmation(ninjutsuAction, undefined)).toBe(false);
    expect(resolveSingleActionDispatch([ninjutsuAction], undefined)).toBe(ninjutsuAction);

    usePreferencesStore.setState({ confirmActivations: true });
    expect(requiresConfirmation(ninjutsuAction, undefined)).toBe(true);
    expect(resolveSingleActionDispatch([ninjutsuAction], undefined)).toBeNull();
  });

  it("on: a published entry without a description still requires the chooser", () => {
    usePreferencesStore.setState({ confirmActivations: true });
    // The engine published an entry (index 0) but serialized no description.
    // The entry's existence is the gate; the display string is not.
    const object = makeTestPinger({
      abilities: [{ effect: { type: "Damage" }, consumes_source: false }],
    });
    expect(requiresConfirmation(pingAbility, object)).toBe(true);
    expect(resolveSingleActionDispatch([pingAbility], object)).toBeNull();
  });

  it("on: an index with no published entry (runtime-granted plot) auto-dispatches", () => {
    usePreferencesStore.setState({ confirmActivations: true });
    // Index 0 is past this object's empty serialized list: the engine's plot
    // special action (CR 702.170f). With no entry there is no ability for the
    // client to gate, so the preference does not apply.
    const object = makeTestPinger({ abilities: [] });
    expect(requiresConfirmation(pingAbility, object)).toBe(false);
    expect(resolveSingleActionDispatch([pingAbility], object)).toBe(pingAbility);
  });

  it("on: a mana ability still auto-dispatches", () => {
    usePreferencesStore.setState({ confirmActivations: true });
    const object = makeTestPinger({
      abilities: [{ effect: { type: "Mana" }, is_mana_ability: true }],
    });
    expect(requiresConfirmation(pingAbility, object)).toBe(false);
    expect(resolveSingleActionDispatch([pingAbility], object)).toBe(pingAbility);
  });

  it("on: a land mana tap still auto-dispatches", () => {
    usePreferencesStore.setState({ confirmActivations: true });
    const object = makeTestPinger({
      name: "Test Land",
      card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [] },
      abilities: [{ effect: { type: "Mana" }, is_mana_ability: true }],
    });
    const tap = tapLandAction(object.id);
    expect(requiresConfirmation(tap, object)).toBe(false);
    expect(resolveSingleActionDispatch([tap], object)).toBe(tap);
  });

  // The opening actions as the engine publishes them: no creature is chosen yet.
  it.each<[string, GameAction]>([
    ["Calamity, Galloping Inferno", { type: "SaddleMount", data: { mount_id: 1, creature_ids: [] } }],
    ["Exploration Broodship", { type: "ActivateStation", data: { spacecraft_id: 1, creature_id: null } }],
  ])("on: a %s action keeps its own creature-choice prompt", (name, action) => {
    usePreferencesStore.setState({ confirmActivations: true });
    // A printed name with none of the synthetic pinger's body or ability: these
    // actions are not abilities of `object.abilities`, so it carries none.
    const object = makeTestPinger({
      name,
      power: null,
      toughness: null,
      abilities: [],
      card_types: name === "Exploration Broodship"
        ? { supertypes: [], core_types: ["Artifact"], subtypes: ["Spacecraft"] }
        : { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Mount"] },
    });
    expect(requiresConfirmation(action, object)).toBe(false);
    expect(resolveSingleActionDispatch([action], object)).toBe(action);
  });

  it("on: a keyword action (Crew) is not forced through the chooser", () => {
    usePreferencesStore.setState({ confirmActivations: true });
    const object = makeTestPinger({
      name: "Smuggler's Copter",
      power: null,
      toughness: null,
      abilities: [],
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Vehicle"] },
    });
    expect(requiresConfirmation(crewAction, object)).toBe(false);
    expect(resolveSingleActionDispatch([crewAction], object)).toBe(crewAction);
  });

  it("resolveObjectActivation: one non-mana ability chooses when on, dispatches when off", () => {
    const object = makeTestPinger();
    const affordances = affordancesFor(object.id);

    expect(resolveObjectActivation([pingAbility], object, affordances, object.id)).toEqual({
      kind: "dispatch",
      action: pingAbility,
    });

    usePreferencesStore.setState({ confirmActivations: true });
    expect(resolveObjectActivation([pingAbility], object, affordances, object.id)).toEqual({
      kind: "choose",
      actions: [pingAbility],
    });
  });
});
