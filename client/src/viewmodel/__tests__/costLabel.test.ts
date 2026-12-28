import { describe, expect, it } from "vitest";

import type { AdditionalCost, GameAction, GameObject, Keyword, ManaCost } from "../../adapter/types.ts";
import { buildGameObject } from "../../test/factories/gameObjectFactory.ts";
import i18n from "../../i18n";
import {
  abilityChoiceLabel,
  abilityLabel,
  additionalCostChoices,
  formatAbilityCost,
  formatBlightCost,
  formatCost,
  formatKnownCost,
  formatTapOneCost,
  spellCostDisplay,
  stripLoyaltyCostPrefix,
  unlessDrawCostLabel,
  unlessPaymentCanBeDeclined,
} from "../costLabel.ts";

it("labels tap and untap directions with truthful descriptors", () => {
  expect(formatTapOneCost({ type: "Creature" })).toBe(
    "Tap an untapped creature",
  );
  expect(formatTapOneCost({ type: "Creature" }, { type: "Untap" })).toBe(
    "Untap a tapped creature",
  );
  expect(formatTapOneCost(
    { type: "ControlledSubtype", subtype: "Citizen" },
    { type: "Untap" },
  )).toBe("Untap a tapped Citizen you control");
  expect(formatKnownCost({
    type: "TapCreatures",
    tap_display: { type: "Creature" },
    direction: { type: "Untap" },
  })).toBe("Untap a tapped creature");
  // Tap direction and a legacy absent direction stay on the tap copy.
  expect(formatKnownCost({
    type: "TapCreatures",
    tap_display: { type: "Creature" },
  })).toBe("Tap an untapped creature");
  // An opponent-land untap descriptor is not emitted by the engine; no
  // false creature label is synthesized here.
  expect(formatKnownCost({
    type: "TapCreatures",
    direction: { type: "Untap" },
  })).toBeNull();
  // Explosive Singularity: the engine's requirement tag tells the two labels apart.
  expect(formatKnownCost({
    type: "TapCreatures",
    requirement: { requirement: "any_number" },
    tap_display: { type: "Creature" },
  })).toBe("Tap any number of untapped creatures");
  // Additional-cost choice labels carry the direction through the localized
  // cost template without frontend inference.
  const untapCost: AdditionalCost = {
    type: "Optional",
    data: {
      cost: {
        type: "TapCreatures",
        tap_display: { type: "Creature" },
        direction: { type: "Untap" },
      },
    },
  };
  const tapCost: AdditionalCost = {
    type: "Optional",
    data: {
      cost: {
        type: "TapCreatures",
        tap_display: { type: "Creature" },
      },
    },
  };
  expect(additionalCostChoices(untapCost).options[0].label).toBe(
    "Pay Untap a tapped creature",
  );
  expect(additionalCostChoices(tapCost).options[0].label).toBe(
    "Pay Tap an untapped creature",
  );
});

it("labels fixed zero and announced Blight X without a default amount", () => {
  expect(formatAbilityCost({ type: "Blight", count: 0 })).toBe("Blight 0");
  expect(formatAbilityCost({ type: "Blight", count: 2 })).toBe("Blight 2");
  expect(formatAbilityCost({
    type: "Blight",
    count: { type: "AnnouncedX", maximum: { type: "Ref" } },
  })).toBe("Blight X (up to the greatest toughness among creatures you control)");
  expect(formatBlightCost(undefined)).toBeNull();
});

function makeObject(overrides: Partial<GameObject> = {}): GameObject {
  return buildGameObject({
    id: 1,
    card_id: 100,
    name: "Test Card",
    card_types: { supertypes: [], core_types: [], subtypes: [] },
    back_face: null,
    ...overrides,
  });
}

describe("abilityChoiceLabel per-variant formatting", () => {
  it("labels CrewVehicle with the keyword N extracted from engine keywords", () => {
    const object = makeObject({
      name: "Skysovereign, Consul Flagship",
      keywords: [
        {
          Crew: { power: 3, once_per_turn: { type: "Unlimited" } },
        } as unknown as Keyword,
      ],
    });
    const action: GameAction = {
      type: "CrewVehicle",
      data: { vehicle_id: 1, creature_ids: [] },
    };
    const result = abilityChoiceLabel(action, object);
    expect(result.label).toBe("Crew 3");
    expect(result.description).toContain("total power 3 or greater");
  });

  it("falls back to 'Crew' when no Crew keyword is present (defensive)", () => {
    // Should never happen in practice, but guards against malformed data.
    const object = makeObject({ name: "Phantom Vehicle", keywords: [] });
    const action: GameAction = {
      type: "CrewVehicle",
      data: { vehicle_id: 1, creature_ids: [] },
    };
    expect(abilityChoiceLabel(action, object).label).toBe("Crew");
  });

  it("labels SaddleMount with Saddle N extracted from keywords", () => {
    const object = makeObject({
      name: "Rodeo Pyrohelix",
      keywords: [{ Saddle: 2 } as Keyword],
    });
    const action: GameAction = {
      type: "SaddleMount",
      data: { mount_id: 1, creature_ids: [] },
    };
    const result = abilityChoiceLabel(action, object);
    expect(result.label).toBe("Saddle 2");
    expect(result.description).toContain("total power 2 or greater");
  });

  it("labels ActivateStation with a fixed label and rules-text description", () => {
    const object = makeObject({
      name: "Monoist Gravliner",
      keywords: ["Station" as Keyword],
    });
    const action: GameAction = {
      type: "ActivateStation",
      data: { spacecraft_id: 1, creature_id: null },
    };
    const result = abilityChoiceLabel(action, object);
    expect(result.label).toBe("Station");
    expect(result.description).toContain("charge counters equal to its power");
  });

  it("labels Equip with a fixed label and rules-text description", () => {
    const object = makeObject({ name: "Sword of Feast and Famine" });
    const action: GameAction = {
      type: "Equip",
      data: { equipment_id: 1, target_id: 5 },
    };
    const result = abilityChoiceLabel(action, object);
    expect(result.label).toBe("Equip");
    expect(result.description).toContain("target creature you control");
  });

  it("labels ReturnToHand costs from ability description (Quirion Ranger)", () => {
    const ability = {
      cost: { type: "ReturnToHand", count: 1 },
      description:
        "Return a Forest you control to its owner's hand: Untap target creature.",
      effect: { type: "Untap" },
    } satisfies GameObject["abilities"][number];
    expect(abilityLabel(ability)).toBe(
      "Return a Forest you control to its owner's hand",
    );
    expect(formatCost({ type: "ReturnToHand", count: 1 })).toBe("Return 1 permanent");
  });

  it("labels Reveal costs formatted with count, card filter and zone", () => {
    expect(
      formatCost({
        type: "Reveal",
        count: 1,
        filter: {
          type: "Typed",
          type_filters: [{ Subtype: "Elf" }],
        },
      }),
    ).toBe("Reveal 1 Elf card from your hand");
  });

  it("labels an ActivateAbility with its serialized cost", () => {
    const object = makeObject({
      name: "Llanowar Elves",
      abilities: [
        {
          cost: { type: "Tap" },
          description: "{T}: Add {G}.",
          effect: {
            type: "Mana",
            produced: { type: "Fixed", colors: ["Green"] },
          },
        } satisfies GameObject["abilities"][number],
      ],
    });
    const action: GameAction = {
      type: "ActivateAbility",
      data: { source_id: 1, ability_index: 0 },
    };
    const result = abilityChoiceLabel(action, object);
    // Mana abilities surface the produced symbol, not the tap cost.
    expect(result.label).toBe("Add {G}");
  });

  it("labels an ActivateAbility that adds one mana of any color", () => {
    const object = makeObject({
      name: "Holdout Settlement",
      abilities: [
        {
          cost: {
            type: "Composite",
            costs: [
              { type: "Tap" },
              { type: "TapCreatures", count: 1 },
            ],
          },
          description: "{T}, Tap an untapped creature you control: Add one mana of any color.",
          effect: {
            type: "Mana",
            produced: {
              type: "AnyOneColor",
              count: { type: "Fixed", value: 1 },
              color_options: ["White", "Blue", "Black", "Red", "Green"],
            },
          },
        } satisfies GameObject["abilities"][number],
      ],
    });
    const action: GameAction = {
      type: "ActivateAbility",
      data: { source_id: 1, ability_index: 0 },
    };

    expect(abilityChoiceLabel(action, object).label).toBe("Add one mana of any color");
  });

  it("labels an ActivateAbility that adds multiple mana of any one color", () => {
    const object = makeObject({
      name: "Gilded Lotus",
      abilities: [
        {
          cost: { type: "Tap" },
          description: "{T}: Add three mana of any one color.",
          effect: {
            type: "Mana",
            produced: {
              type: "AnyOneColor",
              count: { type: "Fixed", value: 3 },
              color_options: ["White", "Blue", "Black", "Red", "Green"],
            },
          },
        } satisfies GameObject["abilities"][number],
      ],
    });
    const action: GameAction = {
      type: "ActivateAbility",
      data: { source_id: 1, ability_index: 0 },
    };

    expect(abilityChoiceLabel(action, object).label).toBe("Add 3 mana of any one color");
  });

  it("labels a non-mana ActivateAbility with its formatted cost", () => {
    const object = makeObject({
      name: "Quicksilver Dagger",
      abilities: [
        {
          cost: { type: "Tap" },
          description: "{T}: Draw a card.",
          effect: { type: "Draw" },
        } satisfies GameObject["abilities"][number],
      ],
    });
    const action: GameAction = {
      type: "ActivateAbility",
      data: { source_id: 1, ability_index: 0 },
    };
    const result = abilityChoiceLabel(action, object);
    expect(result.label).toBe("{T}");
    expect(result.description).toBe("Draw a card.");
  });

  it("attaches the engine's activation cost as a mana option's description (CR 602.1a)", () => {
    const object = makeObject({
      name: "Relic of Legends",
      abilities: [
        {
          cost: { type: "Tap" },
          description: "{T}: Add one mana of any color.",
          is_mana_ability: true,
          effect: {
            type: "Mana",
            produced: {
              type: "AnyOneColor",
              count: { type: "Fixed", value: 1 },
              color_options: ["White", "Blue", "Black", "Red", "Green"],
            },
          },
        } satisfies GameObject["abilities"][number],
      ],
    });
    const action: GameAction = { type: "ActivateAbility", data: { source_id: 1, ability_index: 0 } };
    const result = abilityChoiceLabel(action, object);

    expect(result.label).toBe("Add one mana of any color");
    // CR 602.1a: everything before the colon, taken from the engine's own description.
    expect(result.description).toBe("{T}");
  });

  it("does not attach a cost line to a loyalty ability that adds mana (CR 605.1a — Chandra, Torch of Defiance)", () => {
    const object = makeObject({
      name: "Chandra, Torch of Defiance",
      abilities: [
        {
          cost: { type: "Loyalty", amount: 1 },
          description: "+1: Add {R}{R}.",
          // Pinned so a fixture that silently MISSES the mana branch cannot pass: the
          // branch is what produces `label === "Add {R}{R}"`. A fixture falling to the
          // tail would get stripCostPrefix's bare-loyalty arm => "Add {R}{R}." (trailing
          // period) and the label assertion below would fail. That second assertion —
          // not any other test — is this test's reach-guard.
          effect: { type: "Mana", produced: { type: "Fixed", colors: ["Red", "Red"] } },
        } satisfies GameObject["abilities"][number],
      ],
    });
    const action: GameAction = { type: "ActivateAbility", data: { source_id: 1, ability_index: 0 } };
    const result = abilityChoiceLabel(action, object);

    expect(result.label).toBe("Add {R}{R}");          // reach-guard: proves the mana branch ran
    expect(result.description).toBeUndefined();       // CR 605.1a gate: no cost line

    // Mirrors pages/GamePage.tsx (`label: description ?? stripLoyaltyCostPrefix(label)`,
    // currently :2918, inside the badge branch opened at :2912). Replicated here because
    // mounting GamePage is prohibitively expensive; if GamePage's expression changes,
    // update this replica with it.
    expect(result.description ?? stripLoyaltyCostPrefix(result.label)).toBe("Add {R}{R}");
  });

  it("treats an absent is_mana_ability flag as not a mana ability", () => {
    const object = makeObject({
      name: "Unflagged Mana Source",
      abilities: [
        {
          // CR 605.1a: the engine's verdict is the flag. Absent must read as "not a mana
          // ability" (viewmodel/cardActionChoice.ts:29-32), never as "probably yes".
          cost: { type: "Tap" },
          description: "{T}: Add one mana of any color.",
          effect: {
            type: "Mana",
            produced: {
              type: "AnyOneColor",
              count: { type: "Fixed", value: 1 },
              color_options: ["White", "Blue", "Black", "Red", "Green"],
            },
          },
        } satisfies GameObject["abilities"][number],
      ],
    });
    const action: GameAction = { type: "ActivateAbility", data: { source_id: 1, ability_index: 0 } };
    const result = abilityChoiceLabel(action, object);

    expect(result.label).toBe("Add one mana of any color");  // reach-guard: the mana branch ran
    expect(result.description).toBeUndefined();
  });

  it('attaches no cost line to a mana ability the engine gave no description (no synthesized "Activate")', () => {
    const object = makeObject({
      name: "Descriptionless Mana Source",
      abilities: [
        {
          // `TapCreatures` has no `formatCost` arm, so without the `&& ability.description`
          // conjunct `abilityLabel` would fall through to `formatCost`'s
          // `default: "Activate"` (costLabel.ts:289-290) and that literal word would render
          // as this option's subtitle. Measured: dropping the conjunct yields "Activate".
          cost: {
            type: "TapCreatures",
            requirement: { type: "Count", count: 1 },
            filter: { type: "Any" },
          },
          is_mana_ability: true,
          effect: {
            type: "Mana",
            produced: {
              type: "AnyOneColor",
              count: { type: "Fixed", value: 1 },
              color_options: ["White", "Blue", "Black", "Red", "Green"],
            },
          },
        } satisfies GameObject["abilities"][number],
      ],
    });
    const action: GameAction = { type: "ActivateAbility", data: { source_id: 1, ability_index: 0 } };
    const result = abilityChoiceLabel(action, object);

    expect(result.label).toBe("Add one mana of any color");  // reach-guard: the mana branch ran
    expect(result.description).toBeUndefined();
    expect(result.description).not.toBe("Activate");
  });

  // CR 201.5: `~` binds to the object that has the ability. The NON-mana tail of
  // `abilityChoiceLabel` feeds the same ability-choice modal (GamePage.tsx:2899 →
  // ChoiceModal) as the mana branch above, so both must substitute or the modal shows one
  // substituted row next to a raw-tilde one. Both fixtures are verbatim engine descriptions
  // from the reported Kilo board dump
  // (`.kilo-dump/game-state-turn-1-2026-07-22T20-04-12-617Z.json`, objects 110 and 7).
  // Census population for every count in this test: that dump's 293 `kind: "Activated"`
  // abilities — 22 leak `~` into the cost text, 20 into the effect text. Widening to all 368
  // abilities (i.e. adding the 75 `kind: "Spell"` rows) gives 29/27 instead, so the two
  // number sets must not be mixed.
  it("substitutes ~ on the non-mana activated-ability path, in both label and description (CR 201.5)", () => {
    const action: GameAction = { type: "ActivateAbility", data: { source_id: 1, ability_index: 0 } };

    // Leak site 1 — the COST text, which becomes the option's `label`.
    const ghostQuarter = abilityChoiceLabel(
      action,
      makeObject({
        name: "Ghost Quarter",
        abilities: [
          {
            cost: {
              type: "Composite",
              costs: [{ type: "Tap" }, { type: "Sacrifice", count: 1 }],
            },
            description:
              "{T}, Sacrifice ~: Destroy target land. Its controller may search their library for a basic land card, put it onto the battlefield, then shuffle.",
            // Not `Mana`, so this fixture provably reaches the tail and not the branch at :415.
            effect: { type: "Destroy" },
          } satisfies GameObject["abilities"][number],
        ],
      }),
    );
    expect(ghostQuarter.label).toBe("{T}, Sacrifice Ghost Quarter");
    expect(ghostQuarter.description).toBe(
      "Destroy target land. Its controller may search their library for a basic land card, put it onto the battlefield, then shuffle.",
    );

    // Leak site 2 — the EFFECT text, which becomes the option's `description` after
    // `stripCostPrefix`. Disjoint from site 1 within that same `kind: "Activated"`
    // population: none of the 293 leaks into both. (All 7 overlaps in the wider 29/27 figures
    // are `kind: "Spell"` rows whose descriptions carry no colon, so `abilityLabel` and
    // `stripCostPrefix` both fall through to the whole string.)
    const hawkeye = abilityChoiceLabel(
      action,
      makeObject({
        name: "Hawkeye, Avenging Archer",
        abilities: [
          {
            cost: { type: "Tap" },
            description: "{T}: ~ deals 1 damage to any target.",
            effect: { type: "DealDamage" },
          } satisfies GameObject["abilities"][number],
        ],
      }),
    );
    expect(hawkeye.label).toBe("{T}");
    expect(hawkeye.description).toBe("Hawkeye, Avenging Archer deals 1 damage to any target.");
  });
});

describe("additionalCostChoices — multikicker (issue #454)", () => {
  const repeatableKicker: AdditionalCost = {
    type: "Kicker",
    data: {
      costs: [{ type: "Mana", cost: { type: "Cost", shards: [], generic: 2 } }],
      repeatable: true,
    },
  };

  it("first prompt (timesKicked 0) offers a non-cancel 'cast without kicking' decline", () => {
    const { title, options } = additionalCostChoices(repeatableKicker, 0);

    expect(title.toLowerCase()).toContain("multikicker");
    const pay = options.find((o) => o.id === "0")!;
    const decline = options.find((o) => o.id === "1")!;
    expect(pay.label).toContain("kick it");
    expect(decline.label).toBe("Cast without kicking");
    expect(decline.label.toLowerCase()).not.toContain("skip");
    expect(decline.label.toLowerCase()).not.toContain("cancel");
    expect(decline.description?.toLowerCase()).toContain("still resolves");
  });

  it("re-prompt (timesKicked 2) shows the kick count and a 'finish casting' decline", () => {
    const { title, options } = additionalCostChoices(repeatableKicker, 2);

    expect(title).toContain("kicked 2");
    const decline = options.find((o) => o.id === "1")!;
    expect(decline.label).toContain("finish casting");
    expect(decline.label).toContain("(kicked 2×)");
    expect(decline.label.toLowerCase()).not.toContain("cancel");
  });
});

describe("additionalCostChoices — repeatable additional cost", () => {
  const repeatableCost: AdditionalCost = {
    type: "Optional",
    data: {
      cost: { type: "Mana", cost: { type: "Cost", shards: [], generic: 1 } },
      repeatable: true,
    },
  };

  it("first prompt offers a non-cancel decline", () => {
    const { title, options } = additionalCostChoices(repeatableCost, 0);

    expect(title).toContain("Pay additional cost");
    expect(options.find((o) => o.id === "0")?.label).toBe("Pay {1}");
    expect(options.find((o) => o.id === "1")?.label).toBe("Cast without paying");
  });

  it("re-prompt shows the payment count and finish-casting decline", () => {
    const { title, options } = additionalCostChoices(repeatableCost, 2);

    expect(title).toContain("paid 2");
    const decline = options.find((o) => o.id === "1")!;
    expect(decline.label).toContain("finish casting");
    expect(decline.label).toContain("(paid 2×)");
  });
});

describe("additionalCostChoices — option ids are engine option indices", () => {
  it("lists every Choice alternative in printed order (Dusk Mangler, #10442)", () => {
    const threeWay: AdditionalCost = {
      type: "Choice",
      data: [
        { type: "Sacrifice", target: { type: "Any" }, count: 1 },
        { type: "Discard", count: 1 },
        { type: "PayLife", amount: { type: "Fixed", value: 4 } },
      ],
    };

    const { title, options } = additionalCostChoices(threeWay);
    expect(title).toBe("Choose a cost");

    expect(options.map((o) => o.id)).toEqual(["0", "1", "2"]);
  });

  it("offers a Required cost as its single payment, leaving cancel to the close button", () => {
    const required: AdditionalCost = {
      type: "Required",
      data: { type: "Mana", cost: { type: "Cost", shards: [], generic: 1 } },
    };

    const { options } = additionalCostChoices(required);

    expect(options.map((o) => o.id)).toEqual(["0"]);
  });
});

describe("additionalCostChoices — engine-interpreted exile count tags (F1-T3)", () => {
  // Exact production wire shape from F1-T1 (March of Otherworldly Light's
  // Optional offer), with the post-serde "any-number" tag in `count`.
  // `formatFilteredCard` ignores filter properties (pre-existing gap), so
  // the white-card filter renders the generic "cards" noun.
  const marchOffer: AdditionalCost = {
    type: "Optional",
    data: {
      cost: {
        type: "Exile",
        count: "any-number",
        zone: "Hand",
        filter: {
          type: "Typed",
          type_filters: ["Card"],
          controller: "You",
          properties: [
            { type: "HasColor", color: "White" },
            { type: "InZone", zone: "Hand" },
          ],
        },
      },
    },
  };

  it("reads 'any number' in the offer prompt, never the raw sentinel", () => {
    const { title, options } = additionalCostChoices(marchOffer, 0);
    expect(title).toContain("any number");
    expect(title).not.toContain("4294967294");
    expect(title).not.toContain("undefined");
    expect(options.find((o) => o.id === "0")?.label).toContain("any number");
  });

  it("renders the Harvest Pyre X-tag projection as 'X'", () => {
    // Post-serde projection of Harvest Pyre's export record
    // (`Required Exile{count: 4294967295, zone: Graveyard, filter: null}`).
    expect(
      formatAbilityCost({
        type: "Exile",
        count: "X",
        zone: "Graveyard",
        filter: null,
      }),
    ).toBe("Exile X cards from your graveyard");
  });
});

describe("formatAbilityCost", () => {
  // CR 101.4: `QuantityRef::PlayerChosenNumber` renders the cross-player fold the
  // engine supplies — "the highest number" for `Max`, "the lowest number" for
  // `Min` — and falls back to the bare noun for a single-player scope, which
  // carries no fold. All three go through the i18n boundary, so the assertions
  // read the `en` catalog rather than frontend-authored literals.
  it.each([
    ["Max", "Pay the highest number life"],
    ["Min", "Pay the lowest number life"],
  ])("formats a chosen-number cost for the %s fold", (aggregate, expected) => {
    expect(
      formatAbilityCost({
        type: "PayLife",
        amount: {
          type: "Ref",
          qty: {
            type: "PlayerChosenNumber",
            player: { type: "AllPlayers", aggregate },
          },
        },
      }),
    ).toBe(expected);
  });

  it("falls back to the bare noun for a scoped chosen number", () => {
    expect(
      formatAbilityCost({
        type: "PayLife",
        amount: {
          type: "Ref",
          qty: {
            type: "PlayerChosenNumber",
            player: { type: "ScopedPlayer" },
          },
        },
      }),
    ).toBe("Pay the chosen number life");
  });

  it("formats disjunctive activation cost branches", () => {
    expect(formatAbilityCost({
      type: "OneOf",
      costs: [
        { type: "Mana", cost: { type: "Cost", shards: [], generic: 1 } },
        { type: "PayLife", amount: { type: "Fixed", value: 2 } },
      ],
    })).toBe("{1} or Pay 2 life");
  });

  it("formats the external-tag mana wire shape", () => {
    expect(formatAbilityCost({
      type: "Mana",
      cost: { type: "Cost", shards: ["Blue"], generic: 2 },
    })).toBe("{2}{U}");
  });

  it("formats typed discard filters from the server wire shape", () => {
    expect(formatAbilityCost({
      type: "Discard",
      count: { type: "Fixed", value: 1 },
      filter: { type: "Typed", type_filters: [{ Non: "Land" }], controller: null, properties: [] },
      random: "Chosen",
      self_ref: "AnyCard",
    })).toBe("Discard 1 nonLand card");
  });

  it("formats exile filters and zones from the server wire shape", () => {
    expect(formatAbilityCost({
      type: "Exile",
      count: { type: "Fixed", value: 2 },
      zone: "Graveyard",
      filter: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] },
    })).toBe("Exile 2 Creature cards from your graveyard");
  });

  // F1-T2: the engine sends Exile counts as raw numbers, not QuantityExpr
  // objects — these rows feed that exact emitted shape.
  it("formats a raw-number singular exile count", () => {
    expect(formatAbilityCost({
      type: "Exile",
      count: 1,
      zone: "Graveyard",
      filter: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] },
    })).toBe("Exile 1 Creature card from your graveyard");
  });

  it("formats a raw-number plural exile count", () => {
    expect(formatAbilityCost({
      type: "Exile",
      count: 2,
      zone: "Graveyard",
      filter: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] },
    })).toBe("Exile 2 Creature cards from your graveyard");
  });

  it("routes exile templates through the active locale with engine values as interpolation", async () => {
    const key = "resolutionOptionalPayment.cost.exile";
    const previousLanguage = i18n.language;
    const previousTemplate = String(i18n.getResource("de", "game", key));
    i18n.addResource("de", "game", key, "LOK {{count}} {{cards}} / {{zone}}");
    await i18n.changeLanguage("de");
    try {
      expect(formatAbilityCost({
        type: "Exile",
        count: { type: "Fixed", value: 2 },
        zone: "Graveyard",
        filter: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] },
      })).toBe("LOK 2 Creature-Karten / deinem Friedhof");
    } finally {
      i18n.addResource("de", "game", key, previousTemplate);
      await i18n.changeLanguage(previousLanguage);
    }
  });
});

describe("spellCostDisplay", () => {
  const cost = (generic: number, shards: string[] = []): ManaCost => ({
    type: "Cost",
    generic,
    shards,
  });
  const noCost: ManaCost = { type: "NoCost" };

  it("shows the printed cost, not reduced, when the engine reports no override", () => {
    const printed = cost(7, ["Blue", "Blue", "Blue"]);
    const { displayCost, isReduced } = spellCostDisplay(undefined, printed);
    expect(displayCost).toBe(printed);
    expect(isReduced).toBe(false);
  });

  it("flags a smaller effective Cost as reduced", () => {
    const { displayCost, isReduced } = spellCostDisplay(cost(3, ["Blue"]), cost(5, ["Blue"]));
    expect(displayCost).toEqual(cost(3, ["Blue"]));
    expect(isReduced).toBe(true);
  });

  // CR 118.9: Omniscience reports the effective cost as NoCost against a real
  // printed cost — a reduction to {0}, so the pips must render (green {0}).
  it("flags a NoCost effective cost against a real printed cost as reduced (Omniscience)", () => {
    const { displayCost, isReduced } = spellCostDisplay(noCost, cost(7, ["Blue", "Blue", "Blue"]));
    expect(displayCost).toEqual(noCost);
    expect(isReduced).toBe(true);
  });

  // A naturally-free card (token, Ancestral Vision) has no printed cost and must
  // never be flagged reduced — no {0} overlay.
  it("does not flag a naturally-free card (no printed cost) as reduced", () => {
    const { isReduced } = spellCostDisplay(noCost, noCost);
    expect(isReduced).toBe(false);
  });

  it("does not flag an unchanged effective cost as reduced", () => {
    const { isReduced } = spellCostDisplay(cost(5, ["Blue"]), cost(5, ["Blue"]));
    expect(isReduced).toBe(false);
  });
});

// CR 118.9 + CR 118.3: Invigorate's alternative cost "have an opponent gain 3 life"
// is an engine `EffectCost { GainLife { player: Typed(Opponent) } }`. The label is
// display-only formatting of those engine fields.
describe("formatAbilityCost — recipient effect-cost", () => {
  const opponentGainsThree = {
    type: "EffectCost",
    effect: {
      type: "GainLife",
      amount: { type: "Fixed", value: 3 },
      player: { type: "Typed", type_filters: [], controller: "Opponent", properties: [] },
    },
  };

  it("labels the opponent life-gain cost", () => {
    expect(formatAbilityCost(opponentGainsThree)).toBe("Have an opponent gain 3 life");
  });

  it("labels both sides of the alternative-cost choice", () => {
    const choice: AdditionalCost = {
      type: "Choice",
      data: [
        opponentGainsThree,
        { type: "Mana", cost: { type: "Cost", generic: 2, shards: ["Green"] } },
      ],
    } as unknown as AdditionalCost;
    const { options } = additionalCostChoices(choice);
    expect(options.map((o) => o.label)).toEqual(["Have an opponent gain 3 life", "{2}{G}"]);
  });

  it("labels the each-other-player life-gain cost", () => {
    expect(
      formatAbilityCost({
        type: "EffectCost",
        effect: {
          type: "GainLife",
          amount: { type: "Fixed", value: 6 },
          player: {
            type: "PlayerMatching",
            player: { type: "AllExcept", exclude: { type: "Controller" } },
          },
        },
      }),
    ).toBe("Have each other player gain 6 life");
  });

  it("keeps the generic label for effect-costs it does not describe", () => {
    expect(
      formatAbilityCost({
        type: "EffectCost",
        effect: { type: "RevealHand", target: { type: "SelfRef" } },
      }),
    ).toBe("Activate");
    expect(
      formatAbilityCost({
        type: "EffectCost",
        effect: {
          type: "GainLife",
          amount: { type: "Fixed", value: 3 },
          player: { type: "Controller" },
        },
      }),
    ).toBe("Activate");
  });
});

describe("unlessDrawCostLabel renders the engine-resolved draw", () => {
  it("names a single one-card instruction as drawing a card", () => {
    expect(unlessDrawCostLabel({ cards: 1, instructions: 1, stage: "Offered" })).toBe(
      i18n.t("game:gamePage.cost.draw"),
    );
  });

  it("counts a multi-card instruction", () => {
    expect(unlessDrawCostLabel({ cards: 3, instructions: 1, stage: "Offered" })).toBe(
      i18n.t("game:gamePage.cost.drawCount", { count: 3 }),
    );
  });

  it("shows a resolved zero instead of drawing a card", () => {
    const label = unlessDrawCostLabel({ cards: 0, instructions: 1, stage: "Offered" });
    expect(label).toBe(i18n.t("game:gamePage.cost.drawCount", { count: 0 }));
    expect(label).not.toBe(i18n.t("game:gamePage.cost.draw"));
  });

  it("appends the repetition the engine supplies", () => {
    expect(unlessDrawCostLabel({ cards: 1, instructions: 65, stage: "Offered" })).toBe(
      `${i18n.t("game:gamePage.cost.draw")} × 65`,
    );
  });
});

describe("unlessPaymentCanBeDeclined follows the engine's payment stage", () => {
  it("offers a decline while the payment is only offered", () => {
    expect(unlessPaymentCanBeDeclined({ cards: 1, instructions: 3, stage: "Offered" })).toBe(true);
  });

  it("offers a decline for a cost that is not a draw", () => {
    expect(unlessPaymentCanBeDeclined(undefined)).toBe(true);
  });

  it("offers no decline once the payment is continuing", () => {
    expect(unlessPaymentCanBeDeclined({ cards: 1, instructions: 2, stage: "Continuing" })).toBe(
      false,
    );
  });
});

describe("optional mana operands", () => {
  const choices = (data: unknown) => additionalCostChoices({ type: "Optional", data } as AdditionalCost, 0, "Other");
  it.each([
    [0, [], "{0}"], [3, [], "{3}"], [2, ["Blue"], "{2}{U}"],
    [3, ["X"], "{3}{X}"],
  ] as const)("preserves an explicit price %s %j", (generic, shards, label) => {
    expect(choices({ cost: { type: "Mana", cost: { type: "Cost", generic, shards } } }).options)
      .toEqual([{ id: "0", label: `Pay ${label}` }, { id: "1", label: "Skip" }]);
  });
  it.each([
    undefined, {}, { cost: { type: "Mana" } },
    ...[{ generic: 3 }, { shards: [] },
      ...[-1, 0.5, 2 ** 32, "3"].map((generic) => ({ generic, shards: [] })),
      ...[["X", "Bogus"], ["Bogus"], [null], {}, 7].map((shards) => ({ generic: 3, shards })),
    ].map((fields) => ({ cost: { type: "Mana", cost: { type: "Cost", ...fields } } })),
  ])("withholds actions and prices for %j", (data) => {
    const prompt = choices(data);
    expect(prompt.options).toEqual([]);
    expect(prompt.title).not.toMatch(/[{}]/);
  });
});
