import { describe, expect, it } from "vitest";

import {
  isCustomFormatRulesShape,
  isFormatConfigShape,
} from "../format-config-shape";
import type { CustomFormatRules, FormatConfig } from "../types";

/**
 * These guards stand between `JSON.parse` and code that reads `.min_players`,
 * `.deck_size.type`, `.custom_rules`, and so on. TypeScript is erased at
 * runtime, so nothing else validates either of the two untrusted ingresses —
 * `localStorage` rehydration and a broker's `PeerInfo`/`JoinTargetInfo` frame.
 */

function builtInConfig(): FormatConfig {
  return {
    format: "Commander",
    starting_life: 40,
    min_players: 2,
    max_players: 6,
    deck_size: { type: "Exactly", data: 100 },
    singleton: true,
    command_zone: true,
    commander_damage_threshold: 21,
    poison_counter_threshold: 10,
    range_of_influence: null,
    team_based: false,
    uses_commander: true,
    supplies_fixed_deck: false,
    sideboard_policy: { type: "Forbidden" },
    default_deck_copy_limit: { type: "UpTo", data: 1 },
    allow_debug_actions: false,
  };
}

function customRules(id = 0): CustomFormatRules {
  return {
    id,
    structural: {
      starting_life: 20,
      min_players: 2,
      max_players: 4,
      deck_size: { type: "Minimum", data: 60 },
      singleton: false,
      command_zone_mode: "Disabled",
      range_of_influence: null,
      team_based: false,
      sideboard_policy: { type: "Limited", data: 15 },
      default_deck_copy_limit: { type: "UpTo", data: 4 },
      // Present because the engine always emits it; the persisted-before-the-
      // field case drops it explicitly in its own test below.
      poison_counter_threshold: 10,
    },
    legality: {
      legal_sets: null,
      // Present because the engine always emits it; the persisted-before-the-
      // field case drops it explicitly in its own test below.
      legal_cards: [],
      banned: [],
      restricted: [],
      legacy: {
        mana_burn: "Modern",
        damage_timing: "Modern",
        wish_scope: "PostM10SideboardOnly",
        legend_rule_scope: "Modern",
        // Present here because the engine always emits it; the
        // persisted-before-the-axis case drops it explicitly below.
        ante: "Excluded",
      },
    },
  };
}

function customConfig(id = 0): FormatConfig {
  return {
    format: `Custom:${id}`,
    starting_life: 20,
    min_players: 2,
    max_players: 4,
    deck_size: { type: "Minimum", data: 60 },
    singleton: false,
    command_zone: false,
    commander_damage_threshold: null,
    poison_counter_threshold: 10,
    range_of_influence: null,
    team_based: false,
    uses_commander: false,
    supplies_fixed_deck: false,
    sideboard_policy: { type: "Limited", data: 15 },
    default_deck_copy_limit: { type: "UpTo", data: 4 },
    allow_debug_actions: false,
    custom_rules: customRules(id),
  };
}

describe("isFormatConfigShape", () => {
  it("accepts a well-formed built-in config", () => {
    expect(isFormatConfigShape(builtInConfig())).toBe(true);
  });

  it("accepts a well-formed custom config", () => {
    expect(isFormatConfigShape(customConfig())).toBe(true);
    expect(isFormatConfigShape(customConfig(7))).toBe(true);
  });

  it("rejects non-objects outright", () => {
    for (const value of [null, undefined, 3, "Commander", [], true]) {
      expect(isFormatConfigShape(value)).toBe(false);
    }
  });

  // Every REQUIRED field, one at a time. A guard that silently stops checking a
  // field after a refactor is the failure mode this catches.
  it.each([
    "format",
    "starting_life",
    "min_players",
    "max_players",
    "deck_size",
    "singleton",
    "command_zone",
    // Required (`number | null`, no `?:`) — the engine's `commander_damage_threshold`
    // carries no `#[serde(skip_serializing_if)]`, so a genuine serialized
    // FormatConfig always has the key. A blob missing it entirely is not a
    // real serialization, not a `None`. See the sibling `isOptionalInteger`
    // helper for fields that ARE genuinely allowed to omit their key.
    "commander_damage_threshold",
    "team_based",
    "uses_commander",
    "sideboard_policy",
    "default_deck_copy_limit",
    "allow_debug_actions",
  ])("rejects a config missing %s", (field) => {
    const config: Record<string, unknown> = { ...builtInConfig() };
    delete config[field];
    expect(isFormatConfigShape(config)).toBe(false);
  });

  // The three serde-optional fields. Absent is legal (an older payload simply
  // omits them); present-but-malformed is not. These are the ones easiest to
  // forget precisely because they are invisible in most payloads.
  it("accepts a config omitting the serde-optional fields", () => {
    const {
      range_of_influence: _roi,
      supplies_fixed_deck: _fixed,
      ...withoutOptionals
    } = builtInConfig();
    expect(isFormatConfigShape(withoutOptionals)).toBe(true);
  });

  it("rejects a malformed range_of_influence", () => {
    expect(
      isFormatConfigShape({ ...builtInConfig(), range_of_influence: { default_range: "one" } }),
    ).toBe(false);
    expect(
      isFormatConfigShape({
        ...builtInConfig(),
        range_of_influence: { default_range: 1, player_overrides: { "0": "two" } },
      }),
    ).toBe(false);
  });

  it("rejects a malformed archenemy_player", () => {
    expect(isFormatConfigShape({ ...builtInConfig(), archenemy_player: "0" })).toBe(false);
  });

  it("accepts a well-formed archenemy_player", () => {
    expect(isFormatConfigShape({ ...builtInConfig(), archenemy_player: 0 })).toBe(true);
    expect(isFormatConfigShape({ ...builtInConfig(), archenemy_player: null })).toBe(true);
  });

  it("validates poison_counter_threshold, and accepts a config persisted without it", () => {
    expect(isFormatConfigShape({ ...builtInConfig(), poison_counter_threshold: 15 })).toBe(true);
    // Two-Headed Giant's engine value: no individual threshold.
    expect(isFormatConfigShape({ ...builtInConfig(), poison_counter_threshold: null })).toBe(true);
    expect(isFormatConfigShape({ ...builtInConfig(), poison_counter_threshold: "x" })).toBe(false);
    // A blob written before the field existed: the engine migrates it on ingress.
    const { poison_counter_threshold: _dropped, ...legacy } = builtInConfig();
    expect(isFormatConfigShape(legacy)).toBe(true);
  });

  it("rejects a malformed supplies_fixed_deck", () => {
    expect(isFormatConfigShape({ ...builtInConfig(), supplies_fixed_deck: "yes" })).toBe(false);
  });

  it("accepts the draft-session deck-size provenance and rejects an unknown one", () => {
    expect(isFormatConfigShape({ ...builtInConfig(), deck_size_origin: "DraftSession" })).toBe(true);
    expect(isFormatConfigShape({ ...builtInConfig(), deck_size_origin: "Registry" })).toBe(true);
    expect(isFormatConfigShape({ ...builtInConfig(), deck_size_origin: "Host" })).toBe(false);
  });

  it("rejects a bare integer deck_size (the pre-DeckSizeRule wire shape)", () => {
    expect(isFormatConfigShape({ ...builtInConfig(), deck_size: 100 })).toBe(false);
  });

  it("rejects a tagged union with the wrong payload type", () => {
    expect(
      isFormatConfigShape({ ...builtInConfig(), sideboard_policy: { type: "Limited" } }),
    ).toBe(false);
    expect(
      isFormatConfigShape({ ...builtInConfig(), default_deck_copy_limit: { type: "UpTo" } }),
    ).toBe(false);
  });

  // The engine's `validate_custom_rules_consistency` biconditional, mirrored:
  // `format == Custom(id) <=> custom_rules == Some(rules with that id)`.
  it("rejects a custom format with no custom_rules", () => {
    const { custom_rules: _dropped, ...withoutRules } = customConfig();
    expect(isFormatConfigShape(withoutRules)).toBe(false);
  });

  it("rejects a custom format whose rules id disagrees with the format string", () => {
    expect(
      isFormatConfigShape({ ...customConfig(7), custom_rules: customRules(0) }),
    ).toBe(false);
  });

  it("rejects a built-in format that carries custom_rules", () => {
    expect(
      isFormatConfigShape({ ...builtInConfig(), custom_rules: customRules(0) }),
    ).toBe(false);
  });

  it("rejects a custom format whose rules are themselves malformed", () => {
    const broken = customRules();
    expect(
      isFormatConfigShape({
        ...customConfig(),
        custom_rules: { ...broken, legality: { ...broken.legality, banned: "none" } },
      }),
    ).toBe(false);
  });
});

describe("isCustomFormatRulesShape", () => {
  it("accepts well-formed rules", () => {
    expect(isCustomFormatRulesShape(customRules())).toBe(true);
  });

  it("accepts an Enabled command zone with its full payload", () => {
    const rules = customRules();
    expect(
      isCustomFormatRulesShape({
        ...rules,
        structural: {
          ...rules.structural,
          command_zone_mode: {
            Enabled: { commander_damage_threshold: 21, eligibility_rule: "Standard" },
          },
        },
      }),
    ).toBe(true);
  });

  it("rejects an Enabled command zone missing commander_damage_threshold", () => {
    // Same field, same reasoning as FormatConfig's own required
    // commander_damage_threshold: no skip_serializing_if, so a missing key
    // means the blob was never a real serialized CommandZoneMode.
    const rules = customRules();
    expect(
      isCustomFormatRulesShape({
        ...rules,
        structural: {
          ...rules.structural,
          command_zone_mode: { Enabled: { eligibility_rule: "Standard" } },
        },
      }),
    ).toBe(false);
  });

  it("rejects an Enabled command zone with an unknown eligibility rule", () => {
    const rules = customRules();
    expect(
      isCustomFormatRulesShape({
        ...rules,
        structural: {
          ...rules.structural,
          command_zone_mode: {
            Enabled: { commander_damage_threshold: 21, eligibility_rule: "Bogus" },
          },
        },
      }),
    ).toBe(false);
  });

  it("accepts an Enabled command zone with FreeformAnyCastableCard", () => {
    // Paired with the "Bogus" rejection above so each is non-vacuous: this
    // asserts an accept where that one asserts a reject for the same shape.
    const rules = customRules();
    expect(
      isCustomFormatRulesShape({
        ...rules,
        structural: {
          ...rules.structural,
          command_zone_mode: {
            Enabled: {
              commander_damage_threshold: 21,
              eligibility_rule: "FreeformAnyCastableCard",
            },
          },
        },
      }),
    ).toBe(true);
  });

  it("distinguishes a null legal_sets from a missing one", () => {
    const rules = customRules();
    // `null` means unrestricted — legal, and NOT the same claim as [].
    expect(isCustomFormatRulesShape(rules)).toBe(true);
    expect(
      isCustomFormatRulesShape({
        ...rules,
        legality: { ...rules.legality, legal_sets: ["MH3"] },
      }),
    ).toBe(true);
    const { legal_sets: _dropped, ...legalityWithoutSets } = rules.legality;
    expect(
      isCustomFormatRulesShape({ ...rules, legality: legalityWithoutSets }),
    ).toBe(false);
  });

  it("rejects an unimplemented legacy axis value", () => {
    const rules = customRules();
    expect(
      isCustomFormatRulesShape({
        ...rules,
        legality: {
          ...rules.legality,
          legacy: { ...rules.legality.legacy, mana_burn: "Whatever" },
        },
      }),
    ).toBe(false);
  });

  it("validates legal_cards, and accepts a definition persisted without it", () => {
    const rules = customRules();

    // Present and valid.
    expect(
      isCustomFormatRulesShape({
        ...rules,
        legality: { ...rules.legality, legal_cards: ["Arena", "Sewers of Estark"] },
      }),
    ).toBe(true);

    // Absent: a definition saved before the field existed must still load, or
    // every custom format a player had saved would be discarded.
    const { legal_cards: _dropped, ...legalityWithout } = rules.legality;
    expect(
      isCustomFormatRulesShape({ ...rules, legality: legalityWithout }),
    ).toBe(true);

    // Present but the wrong type — the guard stands between `JSON.parse` and
    // code that will index it, so a non-array must be refused rather than
    // reaching a `.map`.
    for (const bad of ["Arena", 7, {}, [1, 2]]) {
      expect(
        isCustomFormatRulesShape({
          ...rules,
          legality: { ...rules.legality, legal_cards: bad },
        }),
      ).toBe(false);
    }
  });

  it("validates mulligan_rule, and accepts a config persisted without it", () => {
    expect(isFormatConfigShape({ ...builtInConfig(), mulligan_rule: "London" })).toBe(true);
    expect(isFormatConfigShape({ ...builtInConfig(), mulligan_rule: "DrawTenKeepSeven" })).toBe(true);
    expect(isFormatConfigShape({ ...builtInConfig(), mulligan_rule: "Paris" })).toBe(false);
    const { mulligan_rule: _dropped, ...legacy } = builtInConfig();
    expect(isFormatConfigShape(legacy)).toBe(true);
  });

  it("validates the structural poison_counter_threshold, and accepts a definition persisted without it", () => {
    const rules = customRules();
    expect(
      isCustomFormatRulesShape({
        ...rules,
        structural: { ...rules.structural, poison_counter_threshold: 15 },
      }),
    ).toBe(true);
    expect(
      isCustomFormatRulesShape({
        ...rules,
        structural: { ...rules.structural, poison_counter_threshold: "x" },
      }),
    ).toBe(false);
    const { poison_counter_threshold: _dropped, ...structuralWithout } = rules.structural;
    expect(isCustomFormatRulesShape({ ...rules, structural: structuralWithout })).toBe(true);
  });

  it("validates the structural mulligan_rule, and accepts a definition persisted without it", () => {
    const rules = customRules();
    expect(
      isCustomFormatRulesShape({
        ...rules,
        structural: { ...rules.structural, mulligan_rule: "DrawTenKeepSeven" },
      }),
    ).toBe(true);
    expect(
      isCustomFormatRulesShape({
        ...rules,
        structural: { ...rules.structural, mulligan_rule: "Paris" },
      }),
    ).toBe(false);
    const { mulligan_rule: _dropped, ...structuralWithout } = rules.structural;
    expect(isCustomFormatRulesShape({ ...rules, structural: structuralWithout })).toBe(true);
  });

  it("accepts a definition persisted before the ante axis existed", () => {
    // Back-compat with `localStorage`, one of the two untrusted ingresses
    // this guard stands in front of: a `SavedCustomFormat` written before the
    // ante axis carries no `ante` key. Rejecting it would silently discard
    // every custom format a player had already saved. Mirrors the engine's
    // `#[serde(default)]` on the same field.
    const rules = customRules();
    const { ante: _dropped, ...legacyWithoutAnte } = rules.legality.legacy;
    expect(
      isCustomFormatRulesShape({
        ...rules,
        legality: { ...rules.legality, legacy: legacyWithoutAnte },
      }),
    ).toBe(true);
  });

  it("validates the ante axis when present", () => {
    const rules = customRules();
    // Both real values are wire-VALID here. This guard checks shape, not
    // policy: rejecting `Enabled` is the engine's `passes_legacy_axis_gate`
    // job, and duplicating that decision in the display layer would be a
    // second, drifting authority on what the engine implements.
    for (const ante of ["Excluded", "Enabled"]) {
      expect(
        isCustomFormatRulesShape({
          ...rules,
          legality: {
            ...rules.legality,
            legacy: { ...rules.legality.legacy, ante },
          },
        }),
      ).toBe(true);
    }
    expect(
      isCustomFormatRulesShape({
        ...rules,
        legality: {
          ...rules.legality,
          legacy: { ...rules.legality.legacy, ante: "Whatever" },
        },
      }),
    ).toBe(false);
  });
});

describe("removed experimental-dungeons key", () => {
  it("still validates a blob persisting the removed key", () => {
    // Saves and broker frames written before the flag was deleted still
    // carry it. The guard names required fields but never rejects unknown
    // ones, so the stale key — true or false — must not fail validation.
    for (const stale of [true, false]) {
      expect(
        isFormatConfigShape({
          ...builtInConfig(),
          allow_experimental_dungeons: stale,
        }),
      ).toBe(true);
    }
  });
});
